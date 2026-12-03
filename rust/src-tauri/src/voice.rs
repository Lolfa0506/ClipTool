//! Voice commands ("clip das" / "clip that") with the offline WinRT speech recognizer.
//!
//! Uses a fixed SRGS grammar (no dictation, no online service). All WinRT objects live on
//! one dedicated MTA thread; the app talks to it through a channel.

// Nothing in the app calls this module yet.
#![allow(dead_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{Interface, HSTRING};
use windows::Foundation::{EventRegistrationToken, TimeSpan, TypedEventHandler};
use windows::Globalization::Language;
use windows::Media::SpeechRecognition::{
    ISpeechRecognitionConstraint, SpeechContinuousRecognitionCompletedEventArgs,
    SpeechContinuousRecognitionResultGeneratedEventArgs, SpeechContinuousRecognitionSession,
    SpeechRecognitionConfidence, SpeechRecognitionGrammarFileConstraint,
    SpeechRecognitionResultStatus, SpeechRecognizer,
};
use windows::Storage::StorageFile;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

/// Error text when Windows blocks microphone access for desktop apps.
pub const MIC_BLOCKED: &str = "Microphone access is blocked in the Windows privacy settings. \
Turn on Settings > Privacy & security > Microphone > \"Microphone access\" and \
\"Let desktop apps access your microphone\".";
/// Error text when Windows has not asked the user yet whether ClipTool may use the microphone (Store version).
pub const MIC_ASK: &str = "Windows has not allowed the microphone for ClipTool yet. Allow it when Windows asks, or in Settings > Privacy & security > Microphone.";
const MIC_UNAVAILABLE: &str = "No microphone available. Connect or enable a microphone and \
make it the default recording device in the Windows sound settings.";
const SPEECH_PRIVACY: &str = "Speech recognition is blocked by the Windows speech privacy \
settings (Settings > Privacy & security > Speech).";
const NO_RECOGNIZER: &str = "No offline speech recognizer is installed. Add a speech language \
in Windows Settings > Time & language > Speech.";

const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
const SPERR_SPEECH_PRIVACY_POLICY_NOT_ACCEPTED: i32 = 0x8004_5509_u32 as i32;

/// Restart attempts after the system ended the session.
const MAX_RESTARTS: u32 = 5;
const RESTART_DELAY: Duration = Duration::from_secs(2);
/// A session that ran this long gets a fresh restart budget.
const STABLE_RUN: Duration = Duration::from_secs(60);
const START_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// Silence before the system ends a continuous session (24 h, in 100 ns units).
const SILENCE_TIMEOUT: i64 = 24 * 3600 * 10_000_000;

/// How many times a session writes into the log that it was not sure enough.
const UNSURE_LOGGED: u32 = 5;

static GRAMMAR_SEQ: AtomicU32 = AtomicU32::new(0);

/// Keeps the process MTA alive for good. The windows crate caches WinRT factories; if the
/// last MTA thread called RoUninitialize, those cached factories would crash on next use.
fn keep_mta_alive() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if let Err(e) = unsafe { CoIncrementMTAUsage() } {
            log::warn!("voice: CoIncrementMTAUsage failed: {e}");
        }
    });
}

/// RoInitialize(MTA) for the current thread. Ok means RoUninitialize is due later.
fn init_thread() -> windows::core::Result<()> {
    keep_mta_alive();
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
}

/// Language tags this PC can recognise with a grammar (e.g. ["de-DE", "en-US"]), from
/// SpeechRecognizer::SupportedGrammarLanguages().
pub fn languages() -> Vec<String> {
    // Own MTA thread, so the caller's apartment does not matter.
    let worker = std::thread::spawn(|| {
        let init = init_thread().is_ok();
        let tags = match supported_languages() {
            Ok(list) => list.into_iter().map(|(_, tag)| tag).collect(),
            Err(e) => {
                log::warn!("voice: {e}");
                Vec::new()
            }
        };
        if init {
            unsafe { RoUninitialize() };
        }
        tags
    });
    worker.join().unwrap_or_default()
}

/// The phrase list the app uses for a language: German "clip das", "clip speichern",
/// "speicher das"; English "clip that", "save clip", "save that".
pub fn default_phrases(lang: &str) -> Vec<String> {
    let list: &[&str] = if primary_subtag(lang) == "de" {
        &["clip das", "clip speichern", "speicher das"]
    } else {
        &["clip that", "save clip", "save that"]
    };
    list.iter().map(|s| s.to_string()).collect()
}

/// True if a recognised text matches one of the phrases (case-insensitive, ignoring
/// punctuation and extra spaces).
pub fn matches(text: &str, phrases: &[String]) -> bool {
    find_match(text, phrases).is_some()
}

/// The phrase that `text` matches, if any.
fn find_match<'a>(text: &str, phrases: &'a [String]) -> Option<&'a String> {
    let heard = normalize(text);
    if heard.is_empty() {
        return None;
    }
    phrases.iter().find(|p| normalize(p) == heard)
}

/// Lowercase, apostrophes dropped, other punctuation turned into spaces, spaces collapsed.
fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if c != '\'' && c != '\u{2019}' {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "de-DE" -> "de".
fn primary_subtag(lang: &str) -> String {
    lang.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Trimmed, single-spaced phrases; empty ones and duplicates removed.
fn clean_phrases(phrases: &[String]) -> Vec<String> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for p in phrases {
        let key = normalize(p);
        if key.is_empty() || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(p.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters are not allowed in XML 1.0.
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Other words around the command ("okay, clip das mal"): the recognizer skips them.
const OTHER_WORDS: &str = "    <item repeat=\"0-1\"><ruleref special=\"GARBAGE\"/></item>\n";

/// SRGS 1.0 grammar with one public rule: any one of the phrases, with `within_speech` also in the middle
/// of other words.
fn grammar_xml(lang_tag: &str, phrases: &[String], within_speech: bool) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    xml.push_str(&format!(
        "<grammar version=\"1.0\" xml:lang=\"{}\" root=\"command\" tag-format=\"semantics/1.0\" \
         xmlns=\"http://www.w3.org/2001/06/grammar\">\n",
        xml_escape(lang_tag)
    ));
    xml.push_str("  <rule id=\"command\" scope=\"public\">\n");
    if within_speech {
        xml.push_str(OTHER_WORDS);
    }
    xml.push_str("    <one-of>\n");
    for p in phrases {
        xml.push_str(&format!("      <item>{}</item>\n", xml_escape(p)));
    }
    xml.push_str("    </one-of>\n");
    if within_speech {
        xml.push_str(OTHER_WORDS);
    }
    xml.push_str("  </rule>\n</grammar>\n");
    xml
}

/// True if the recognizer understood the command on its own, not in the middle of other words (it writes
/// those as "...").
fn said_alone(text: &str) -> bool {
    !text.contains("...") && !text.contains('\u{2026}')
}

/// Whether what the recognizer understood counts as the command. It is sure enough with high or medium
/// confidence. Low confidence counts only for the command said on its own: a quiet microphone or a game in
/// the background often gives no more, while in the middle of talk "low" is mostly something else. That needs
/// the grammar that tells the two apart (`within_speech`): the plain one squeezes all talk into a command.
fn counts(confidence: SpeechRecognitionConfidence, alone: bool, within_speech: bool) -> bool {
    match confidence {
        SpeechRecognitionConfidence::High | SpeechRecognitionConfidence::Medium => true,
        SpeechRecognitionConfidence::Low => within_speech && alone,
        _ => false,
    }
}

/// Readable text for a WinRT error.
fn win_err(what: &str, e: &windows::core::Error) -> String {
    match e.code().0 {
        E_ACCESSDENIED => MIC_BLOCKED.to_string(),
        SPERR_SPEECH_PRIVACY_POLICY_NOT_ACCEPTED => SPEECH_PRIVACY.to_string(),
        code => format!("{what} failed: {} (HRESULT 0x{:08X})", e.message(), code as u32),
    }
}

/// Readable text for a speech status that is not Success.
fn status_err(what: &str, status: SpeechRecognitionResultStatus) -> String {
    match status {
        SpeechRecognitionResultStatus::MicrophoneUnavailable => match crate::mic::access() {
            crate::mic::Access::Denied => MIC_BLOCKED.to_string(),
            crate::mic::Access::Ask => MIC_ASK.to_string(),
            crate::mic::Access::Allowed => MIC_UNAVAILABLE.to_string(),
        },
        SpeechRecognitionResultStatus::GrammarLanguageMismatch => {
            "The voice command grammar does not match the recognizer language.".to_string()
        }
        SpeechRecognitionResultStatus::GrammarCompilationFailure => {
            "The voice command phrases could not be compiled into a grammar.".to_string()
        }
        other => format!("{what} failed: {}", status_name(other)),
    }
}

fn status_name(status: SpeechRecognitionResultStatus) -> &'static str {
    match status {
        SpeechRecognitionResultStatus::Success => "Success",
        SpeechRecognitionResultStatus::TopicLanguageNotSupported => "TopicLanguageNotSupported",
        SpeechRecognitionResultStatus::GrammarLanguageMismatch => "GrammarLanguageMismatch",
        SpeechRecognitionResultStatus::GrammarCompilationFailure => "GrammarCompilationFailure",
        SpeechRecognitionResultStatus::AudioQualityFailure => "AudioQualityFailure",
        SpeechRecognitionResultStatus::UserCanceled => "UserCanceled",
        SpeechRecognitionResultStatus::TimeoutExceeded => "TimeoutExceeded",
        SpeechRecognitionResultStatus::PauseLimitExceeded => "PauseLimitExceeded",
        SpeechRecognitionResultStatus::NetworkFailure => "NetworkFailure",
        SpeechRecognitionResultStatus::MicrophoneUnavailable => "MicrophoneUnavailable",
        _ => "Unknown",
    }
}

fn confidence_name(c: SpeechRecognitionConfidence) -> &'static str {
    match c {
        SpeechRecognitionConfidence::High => "high",
        SpeechRecognitionConfidence::Medium => "medium",
        SpeechRecognitionConfidence::Low => "low",
        _ => "rejected",
    }
}

/// Supported grammar languages with their tags.
fn supported_languages() -> Result<Vec<(Language, String)>, String> {
    let list = SpeechRecognizer::SupportedGrammarLanguages()
        .map_err(|e| win_err("Listing speech languages", &e))?;
    let count = list.Size().map_err(|e| win_err("Listing speech languages", &e))?;
    let mut out: Vec<(Language, String)> = Vec::new();
    for i in 0..count {
        let Ok(language) = list.GetAt(i) else { continue };
        let Ok(tag) = language.LanguageTag() else { continue };
        let tag = tag.to_string_lossy();
        if !out.iter().any(|(_, t)| t.eq_ignore_ascii_case(&tag)) {
            out.push((language, tag));
        }
    }
    Ok(out)
}

/// Exact tag, else same primary language, else the first supported one.
fn pick_language(lang: &str) -> Result<(Language, String), String> {
    let mut list = supported_languages()?;
    if list.is_empty() {
        return Err(NO_RECOGNIZER.to_string());
    }
    let want = lang.trim();
    let index = list
        .iter()
        .position(|(_, t)| t.eq_ignore_ascii_case(want))
        .or_else(|| list.iter().position(|(_, t)| primary_subtag(t) == primary_subtag(want)))
        .unwrap_or(0);
    let picked = list.swap_remove(index);
    if !picked.1.eq_ignore_ascii_case(want) {
        log::warn!("voice: no recognizer for {want:?}, using {}", picked.1);
    }
    Ok(picked)
}

/// Grammar file in the temp folder, deleted on drop.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0) {
            log::debug!("voice: could not delete {}: {e}", self.0.display());
        }
    }
}

/// Recognizer with the compiled phrase grammar: the one that finds the command also in the middle of other
/// words, or, if this recognizer does not take it, the plain one (false).
fn compile(
    language: &Language,
    tag: &str,
    phrases: &[String],
) -> Result<(SpeechRecognizer, TempFile, bool), String> {
    match compile_one(language, tag, phrases, true) {
        Ok((recognizer, grammar)) => Ok((recognizer, grammar, true)),
        Err(e) => {
            log::warn!("voice: the grammar with other words around the command was not taken ({e}), using the plain one");
            compile_one(language, tag, phrases, false).map(|(recognizer, grammar)| (recognizer, grammar, false))
        }
    }
}

fn compile_one(
    language: &Language,
    tag: &str,
    phrases: &[String],
    within_speech: bool,
) -> Result<(SpeechRecognizer, TempFile), String> {
    let items = clean_phrases(phrases);
    if items.is_empty() {
        return Err("No voice command phrases given.".to_string());
    }
    let path = std::env::temp_dir().join(format!(
        "cliptool-voice-{}-{}.grxml",
        std::process::id(),
        GRAMMAR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, grammar_xml(tag, &items, within_speech))
        .map_err(|e| format!("Could not write the grammar file {}: {e}", path.display()))?;
    let grammar = TempFile(path);

    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(grammar.0.as_os_str()))
        .and_then(|op| op.get())
        .map_err(|e| win_err("Opening the grammar file", &e))?;
    let recognizer = SpeechRecognizer::Create(language)
        .map_err(|e| win_err("Creating the speech recognizer", &e))?;
    let constraint = SpeechRecognitionGrammarFileConstraint::Create(&file)
        .map_err(|e| win_err("Loading the grammar", &e))?;
    recognizer
        .Constraints()
        .and_then(|list| list.Append(&constraint.cast::<ISpeechRecognitionConstraint>()?))
        .map_err(|e| win_err("Adding the grammar", &e))?;
    let status = recognizer
        .CompileConstraintsAsync()
        .and_then(|op| op.get())
        .and_then(|result| result.Status())
        .map_err(|e| win_err("Compiling the voice command grammar", &e))?;
    if status != SpeechRecognitionResultStatus::Success {
        let _ = recognizer.Close();
        return Err(status_err("Compiling the voice command grammar", status));
    }
    Ok((recognizer, grammar))
}

fn start_session(session: &SpeechContinuousRecognitionSession) -> Result<(), String> {
    session
        .StartAsync()
        .and_then(|op| op.get())
        .map_err(|e| win_err("Starting the speech session", &e))
}

/// Messages to the voice thread.
enum Ctl {
    Heard(String),
    Ended(SpeechRecognitionResultStatus),
    Stop,
}

/// Runs the callback; a panic in it must not kill the voice thread.
fn deliver(on_heard: &(dyn Fn(String) + Send + Sync), phrase: String) {
    log::info!("voice: heard command {phrase:?}");
    if catch_unwind(AssertUnwindSafe(|| on_heard(phrase))).is_err() {
        log::error!("voice: command handler panicked");
    }
}

/// The running recognizer. Lives only on the voice thread.
struct Engine {
    recognizer: SpeechRecognizer,
    session: SpeechContinuousRecognitionSession,
    result_token: EventRegistrationToken,
    completed_token: EventRegistrationToken,
    active: Arc<AtomicBool>,
    lang: String,
    /// What the recognizer made out so far: everything, the commands among it, and what may have been one.
    heard: Arc<AtomicU32>,
    commands: Arc<AtomicU32>,
    unsure: Arc<AtomicU32>,
    _grammar: TempFile,
}

impl Engine {
    fn start(lang: &str, phrases: &[String], ctl: Sender<Ctl>) -> Result<Engine, String> {
        let (language, tag) = pick_language(lang)?;
        let mut phrases = phrases.to_vec();
        if primary_subtag(&tag) != primary_subtag(lang) && phrases == default_phrases(lang) {
            // Fallback language: use its own default phrases.
            phrases = default_phrases(&tag);
        }
        let (recognizer, grammar, within_speech) = compile(&language, &tag, &phrases)?;
        let session = recognizer
            .ContinuousRecognitionSession()
            .map_err(|e| win_err("Opening the speech session", &e))?;
        if let Err(e) = session.SetAutoStopSilenceTimeout(TimeSpan { Duration: SILENCE_TIMEOUT }) {
            log::warn!("voice: could not set the silence timeout: {e}");
        }

        let active = Arc::new(AtomicBool::new(true));
        let words = clean_phrases(&phrases);
        let heard_tx = ctl.clone();
        let is_active = active.clone();
        let heard = Arc::new(AtomicU32::new(0));
        let commands = Arc::new(AtomicU32::new(0));
        let unsure = Arc::new(AtomicU32::new(0));
        let (heard_n, commands_n, unsure_n) = (heard.clone(), commands.clone(), unsure.clone());
        let on_result = TypedEventHandler::<
            SpeechContinuousRecognitionSession,
            SpeechContinuousRecognitionResultGeneratedEventArgs,
        >::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            if !is_active.load(Ordering::SeqCst) {
                return Ok(());
            }
            let read = args.Result().and_then(|r| {
                Ok((r.Status()?, r.Confidence()?, r.RawConfidence().unwrap_or(-1.0), r.Text()?))
            });
            match read {
                Ok((status, confidence, raw, text)) => {
                    let text = text.to_string_lossy();
                    log::debug!(
                        "voice: recognized {text:?} ({}, {} confidence)",
                        status_name(status),
                        confidence_name(confidence)
                    );
                    // (The log says that the microphone reaches the recognizer at all, and why a command
                    // did not count. Never what else was said: the grammar knows only the commands.)
                    if heard_n.fetch_add(1, Ordering::SeqCst) == 0 {
                        log::info!("voice: the microphone is heard");
                    }
                    let alone = said_alone(&text);
                    let phrase = find_match(&text, &words).filter(|_| status == SpeechRecognitionResultStatus::Success);
                    match phrase {
                        Some(phrase) if counts(confidence, alone, within_speech) => {
                            commands_n.fetch_add(1, Ordering::SeqCst);
                            log::info!(
                                "voice: understood {phrase:?} ({} confidence, {raw:.2}{})",
                                confidence_name(confidence),
                                if alone { "" } else { ", within other words" }
                            );
                            let _ = heard_tx.send(Ctl::Heard(phrase.clone()));
                        }
                        Some(phrase) if confidence == SpeechRecognitionConfidence::Low => {
                            // (Someone who talks a lot gets many of these: the first few say enough.)
                            if unsure_n.fetch_add(1, Ordering::SeqCst) < UNSURE_LOGGED {
                                log::info!("voice: maybe {phrase:?}, not sure enough (low confidence, {raw:.2})");
                            }
                        }
                        _ => {}
                    }
                }
                Err(e) => log::debug!("voice: could not read a result: {e}"),
            }
            Ok(())
        });
        let result_token = session
            .ResultGenerated(&on_result)
            .map_err(|e| win_err("Registering the result handler", &e))?;

        let on_completed = TypedEventHandler::<
            SpeechContinuousRecognitionSession,
            SpeechContinuousRecognitionCompletedEventArgs,
        >::new(move |_, args| {
            let status = args
                .as_ref()
                .and_then(|a| a.Status().ok())
                .unwrap_or(SpeechRecognitionResultStatus::Unknown);
            let _ = ctl.send(Ctl::Ended(status));
            Ok(())
        });
        let completed_token = match session.Completed(&on_completed) {
            Ok(token) => token,
            Err(e) => {
                let _ = session.RemoveResultGenerated(result_token);
                let _ = recognizer.Close();
                return Err(win_err("Registering the completion handler", &e));
            }
        };

        let engine = Engine {
            recognizer,
            session,
            result_token,
            completed_token,
            active,
            lang: tag,
            heard,
            commands,
            unsure,
            _grammar: grammar,
        };
        if let Err(e) = start_session(&engine.session) {
            engine.close();
            return Err(e);
        }
        Ok(engine)
    }

    /// Handles messages until Stop.
    fn listen(&self, rx: &Receiver<Ctl>, on_heard: &(dyn Fn(String) + Send + Sync)) {
        let mut budget = MAX_RESTARTS;
        let mut since = Instant::now();
        loop {
            match rx.recv() {
                Ok(Ctl::Stop) | Err(_) => return,
                Ok(Ctl::Heard(phrase)) => deliver(on_heard, phrase),
                Ok(Ctl::Ended(status)) => {
                    if status == SpeechRecognitionResultStatus::TimeoutExceeded
                        || since.elapsed() >= STABLE_RUN
                    {
                        budget = MAX_RESTARTS;
                    }
                    log::warn!(
                        "voice: listening ended by the system ({}), restarting",
                        status_name(status)
                    );
                    match self.restart(rx, on_heard, &mut budget) {
                        Some(true) => since = Instant::now(),
                        Some(false) => {
                            log::error!("voice: gave up after {MAX_RESTARTS} restart attempts, trying again every minute");
                            if !self.wait_for_microphone(rx) {
                                return;
                            }
                            budget = MAX_RESTARTS;
                            since = Instant::now();
                        }
                        None => return,
                    }
                }
            }
        }
    }

    /// The microphone is away (unplugged, the PC asleep): once a minute, until it listens again.
    /// False: Stop arrived.
    fn wait_for_microphone(&self, rx: &Receiver<Ctl>) -> bool {
        loop {
            let next = Instant::now() + Duration::from_secs(60);
            loop {
                match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(Ctl::Stop) | Err(RecvTimeoutError::Disconnected) => return false,
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
            if start_session(&self.session).is_ok() {
                log::info!("voice: listening again");
                return true;
            }
        }
    }

    /// Restarts the session after a short delay. Some(true) = running again,
    /// Some(false) = gave up, None = Stop arrived meanwhile.
    fn restart(
        &self,
        rx: &Receiver<Ctl>,
        on_heard: &(dyn Fn(String) + Send + Sync),
        budget: &mut u32,
    ) -> Option<bool> {
        while *budget > 0 {
            *budget -= 1;
            let deadline = Instant::now() + RESTART_DELAY;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match rx.recv_timeout(left) {
                    Ok(Ctl::Stop) | Err(RecvTimeoutError::Disconnected) => return None,
                    Ok(Ctl::Heard(phrase)) => deliver(on_heard, phrase),
                    Ok(Ctl::Ended(_)) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
            match start_session(&self.session) {
                Ok(()) => {
                    log::info!("voice: listening again");
                    return Some(true);
                }
                Err(e) => log::warn!("voice: restart failed: {e}"),
            }
        }
        Some(false)
    }

    /// Ends the session and releases the recognizer.
    fn close(self) {
        self.active.store(false, Ordering::SeqCst);
        log::debug!("voice: stopping session");
        // Cancel, not Stop: Stop waits until what the microphone hears right now is recognised,
        // which with sound from speakers may never end. Fails if the session is not running
        // (e.g. after giving up); that is fine.
        if let Err(e) = self.session.CancelAsync().and_then(|op| op.get()) {
            log::debug!("voice: cancel: {e}");
        }
        log::debug!("voice: session stopped");
        let _ = self.session.RemoveResultGenerated(self.result_token);
        let _ = self.session.RemoveCompleted(self.completed_token);
        if let Err(e) = self.recognizer.Close() {
            log::debug!("voice: close: {e}");
        }
        log::debug!("voice: recognizer closed");
    }

    /// For the log, once listening is over: what came of it.
    fn sum_up(&self) {
        log::info!(
            "voice: stopped listening ({} times something heard, {} commands, {} times not sure enough)",
            self.heard.load(Ordering::SeqCst),
            self.commands.load(Ordering::SeqCst),
            self.unsure.load(Ordering::SeqCst)
        );
    }
}

/// Body of the voice thread.
fn worker(
    lang: &str,
    phrases: &[String],
    on_heard: &(dyn Fn(String) + Send + Sync),
    ctl_tx: Sender<Ctl>,
    ctl_rx: Receiver<Ctl>,
    ready: Sender<Result<String, String>>,
) {
    if let Err(e) = init_thread() {
        let _ = ready.send(Err(format!("Could not initialize WinRT: {e}")));
        return;
    }
    // Scope: all WinRT objects are gone before RoUninitialize.
    {
        match Engine::start(lang, phrases, ctl_tx) {
            Ok(engine) => {
                let _ = ready.send(Ok(engine.lang.clone()));
                drop(ready);
                engine.listen(&ctl_rx, on_heard);
                engine.sum_up();
                engine.close();
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
    }
    unsafe { RoUninitialize() };
    log::debug!("voice: thread done");
}

pub struct VoiceCommands {
    ctl: Option<Sender<Ctl>>,
    done: Option<Receiver<()>>,
    thread: Option<JoinHandle<()>>,
}

impl VoiceCommands {
    /// Listen continuously on the default microphone for any of `phrases` in language `lang`
    /// ("de-DE" or "en-US"; fall back to the first supported language if `lang` isn't available).
    /// Calls `on_heard(phrase)` when one is recognised with Medium or High confidence.
    /// Errors as English strings (e.g. no recognizer for the language, microphone blocked in the
    /// Windows privacy settings).
    pub fn start(
        lang: &str,
        phrases: &[String],
        on_heard: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Result<VoiceCommands, String> {
        if clean_phrases(phrases).is_empty() {
            return Err("No voice command phrases given.".to_string());
        }
        match crate::mic::access() {
            crate::mic::Access::Denied => return Err(MIC_BLOCKED.to_string()),
            // (Listening would end at once, again and again: Windows has to ask first.)
            crate::mic::Access::Ask => return Err(MIC_ASK.to_string()),
            crate::mic::Access::Allowed => {}
        }
        let (ctl_tx, ctl_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let lang_owned = lang.to_string();
        let phrases_owned = phrases.to_vec();
        let worker_tx = ctl_tx.clone();
        let thread = std::thread::Builder::new()
            .name("voice".to_string())
            .spawn(move || {
                worker(&lang_owned, &phrases_owned, &*on_heard, worker_tx, ctl_rx, ready_tx);
                let _ = done_tx.send(());
            })
            .map_err(|e| format!("Could not start the voice thread: {e}"))?;
        let mut voice = VoiceCommands {
            ctl: Some(ctl_tx),
            done: Some(done_rx),
            thread: Some(thread),
        };
        let outcome = match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(used)) => {
                log::info!("voice: listening ({used})");
                return Ok(voice);
            }
            Ok(Err(e)) => e,
            Err(RecvTimeoutError::Timeout) => "The speech recognizer did not start in time.".to_string(),
            Err(RecvTimeoutError::Disconnected) => "The voice thread ended unexpectedly.".to_string(),
        };
        voice.shutdown();
        log::warn!("voice: {outcome}");
        Err(outcome)
    }

    /// Stop listening (also on Drop).
    pub fn stop(mut self) {
        self.shutdown();
    }

    /// Ends the session and joins the thread. False if the thread hung and was left behind.
    fn shutdown(&mut self) -> bool {
        if let Some(tx) = self.ctl.take() {
            let _ = tx.send(Ctl::Stop);
        }
        let Some(thread) = self.thread.take() else { return true };
        let finished = match self.done.take() {
            Some(done) => !matches!(done.recv_timeout(STOP_TIMEOUT), Err(RecvTimeoutError::Timeout)),
            None => true,
        };
        if finished {
            let _ = thread.join();
        } else {
            log::warn!("voice: listener did not stop within {STOP_TIMEOUT:?}, leaving it behind");
        }
        finished
    }
}

impl Drop for VoiceCommands {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::HRESULT;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Media::SpeechRecognition::SpeechRecognizerState;

    fn init_log() {
        let _ = simplelog::WriteLogger::init(
            log::LevelFilter::Debug,
            simplelog::Config::default(),
            std::io::stderr(),
        );
    }

    /// The app runs one recognizer at a time; tests that start one take turns (also with the
    /// test tone of proc_audio, which the microphone would hear).
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        crate::util::audio_test_turn()
    }

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn matches_ignores_case_punctuation_and_spaces() {
        let de = default_phrases("de-DE");
        assert!(matches("clip das", &de));
        assert!(matches("Clip das", &de));
        assert!(matches("  CLIP   das!  ", &de));
        assert!(matches("Clip, das.", &de));
        assert!(matches("Speicher das?", &de));
        assert!(matches("clip-speichern", &de));
        assert!(!matches("clip", &de));
        assert!(!matches("clip das jetzt", &de));
        assert!(!matches("clip that", &de));
        assert!(!matches("", &de));
        assert!(!matches(" ?! ", &de));
        assert!(!matches("clip das", &[]));

        let en = default_phrases("en-US");
        assert!(matches("Clip that.", &en));
        assert!(matches("SAVE CLIP", &en));
        assert!(!matches("clip das", &en));

        assert!(matches("SPEICHER DAS ÄÖÜ", &list(&["speicher das äöü"])));
        assert!(matches("That's it", &list(&["thats it"])));
        assert!(!matches("", &list(&["", " "])));
        assert!(!matches("!", &list(&["?"])));
        assert_eq!(find_match("Save that!", &en), Some(&"save that".to_string()));
    }

    #[test]
    fn default_phrases_per_language() {
        let de = list(&["clip das", "clip speichern", "speicher das"]);
        let en = list(&["clip that", "save clip", "save that"]);
        assert_eq!(default_phrases("de-DE"), de);
        assert_eq!(default_phrases("de"), de);
        assert_eq!(default_phrases("DE_at"), de);
        assert_eq!(default_phrases("en-US"), en);
        assert_eq!(default_phrases("en-GB"), en);
        assert_eq!(default_phrases("fr-FR"), en);
        assert_eq!(default_phrases(""), en);
        assert_eq!(default_phrases("dev"), en);
    }

    #[test]
    fn clean_phrases_trims_and_dedupes() {
        let got = clean_phrases(&list(&["  clip   das ", "Clip das!", "", " ?", "save that"]));
        assert_eq!(got, list(&["clip das", "save that"]));
    }

    #[test]
    fn grammar_xml_is_valid_with_special_characters() {
        let phrases = list(&["Tom & Jerry", "a < b > c", "sag \"hallo\" & 'tschüss'", "Spaß ärgern", "bell\u{7}"]);
        let xml = grammar_xml("de-DE", &phrases, false);
        assert!(!xml.contains("GARBAGE"));
        assert!(xml.contains("Tom &amp; Jerry"));
        assert!(xml.contains("a &lt; b &gt; c"));
        assert!(!xml.contains("Tom & Jerry"));
        assert!(xml.contains("Spaß ärgern"));

        // Parse with the Windows XML parser and read the items back.
        let doc = XmlDocument::new().expect("XmlDocument");
        doc.LoadXml(&HSTRING::from(xml.as_str())).expect("grammar must be well-formed XML");
        let root = doc.DocumentElement().expect("root element");
        assert_eq!(root.TagName().expect("tag").to_string_lossy(), "grammar");
        assert_eq!(root.GetAttribute(&HSTRING::from("xml:lang")).expect("lang").to_string_lossy(), "de-DE");
        let items = doc.GetElementsByTagName(&HSTRING::from("item")).expect("items");
        let count = items.Length().expect("count");
        let texts: Vec<String> = (0..count)
            .map(|i| items.Item(i).and_then(|n| n.InnerText()).expect("item text").to_string_lossy())
            .collect();
        assert_eq!(
            texts,
            list(&["Tom & Jerry", "a < b > c", "sag \"hallo\" & 'tschüss'", "Spaß ärgern", "bell "])
        );
    }

    #[test]
    fn grammar_compiles_with_the_recognizer() {
        let _turn = one_at_a_time();
        let Ok((language, tag)) = pick_language("de-DE") else {
            eprintln!("skipped: no speech grammar language installed");
            return;
        };
        let phrases = list(&["clip das", "Spaß ärgern", "Tom & Jerry"]);
        match compile(&language, &tag, &phrases) {
            Ok((recognizer, grammar, within_speech)) => {
                eprintln!("{tag}: the command within other words: {within_speech}");
                assert!(grammar.0.exists());
                let path = grammar.0.clone();
                let _ = recognizer.Close();
                drop(grammar);
                assert!(!path.exists(), "grammar file must be deleted");
            }
            Err(e) => panic!("grammar for {tag} did not compile: {e}"),
        }
    }

    #[test]
    fn grammar_with_other_words_around_the_command() {
        let phrases = list(&["clip das", "speicher das"]);
        let xml = grammar_xml("de-DE", &phrases, true);
        // Well-formed, the same phrases, and other words allowed before and after them.
        let doc = XmlDocument::new().expect("XmlDocument");
        doc.LoadXml(&HSTRING::from(xml.as_str())).expect("grammar must be well-formed XML");
        let refs = doc.GetElementsByTagName(&HSTRING::from("ruleref")).expect("rulerefs");
        assert_eq!(refs.Length().expect("count"), 2);
        let first = xml.find("GARBAGE").expect("before");
        let last = xml.rfind("GARBAGE").expect("after");
        let list_at = xml.find("<one-of>").expect("phrases");
        assert!(first < list_at && list_at < last, "{xml}");
        assert!(xml.contains("<item>clip das</item>") && xml.contains("<item>speicher das</item>"));
        // What the recognizer writes for it is still the command.
        let de = default_phrases("de-DE");
        assert!(matches("... clip das ...", &de));
        assert!(matches("clip das ...", &de));
        assert!(matches("\u{2026} Clip das", &de));
    }

    #[test]
    fn what_counts_as_the_command() {
        use SpeechRecognitionConfidence as C;
        assert!(said_alone("clip das"));
        assert!(!said_alone("... clip das"));
        assert!(!said_alone("clip das \u{2026}"));
        for (alone, within_speech) in [(true, true), (true, false), (false, true), (false, false)] {
            assert!(counts(C::High, alone, within_speech));
            assert!(counts(C::Medium, alone, within_speech));
            assert!(!counts(C::Rejected, alone, within_speech));
        }
        assert!(counts(C::Low, true, true), "said on its own into a quiet microphone");
        assert!(!counts(C::Low, false, true), "in the middle of talk");
        assert!(!counts(C::Low, true, false), "the plain grammar cannot tell: as sure as before");
    }

    #[test]
    fn access_denied_maps_to_mic_blocked() {
        let e = windows::core::Error::from(HRESULT(E_ACCESSDENIED));
        assert_eq!(win_err("Starting the speech session", &e), MIC_BLOCKED);
        let other = windows::core::Error::from(HRESULT(0x8000_4005_u32 as i32));
        assert!(win_err("Doing X", &other).starts_with("Doing X failed"));
        let status = status_err("X", SpeechRecognitionResultStatus::MicrophoneUnavailable);
        assert!(status == MIC_BLOCKED || status == MIC_ASK || status == MIC_UNAVAILABLE);
    }

    #[test]
    fn languages_and_fallback() {
        let langs = languages();
        eprintln!("speech grammar languages: {langs:?}");
        if langs.is_empty() {
            eprintln!("skipped: no speech grammar language installed");
            return;
        }
        let (_, tag) = pick_language("xx-XX").expect("fallback language");
        assert_eq!(tag, langs[0]);
    }

    #[test]
    fn handle_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<VoiceCommands>();
    }

    #[test]
    fn restarts_after_the_session_ends() {
        let _turn = one_at_a_time();
        init_log();
        if languages().is_empty() {
            eprintln!("skipped: no speech grammar language installed");
            return;
        }
        let init = init_thread().is_ok();
        {
            let (tx, rx) = mpsc::channel();
            let engine = match Engine::start("de-DE", &default_phrases("de-DE"), tx.clone()) {
                Ok(engine) => engine,
                Err(e) => {
                    assert_eq!(e, MIC_BLOCKED, "only the microphone-blocked error is acceptable here");
                    return;
                }
            };
            // End the session like the system would; Completed fires and listen() restarts it.
            engine.session.CancelAsync().and_then(|op| op.get()).expect("end session");
            let stopper = tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(RESTART_DELAY + Duration::from_secs(2));
                let _ = stopper.send(Ctl::Stop);
            });
            engine.listen(&rx, &|_| {});
            let state = engine.recognizer.State().expect("recognizer state");
            assert_ne!(state, SpeechRecognizerState::Idle, "session must run again after restart");
            engine.close();
        }
        if init {
            unsafe { RoUninitialize() };
        }
    }

    #[test]
    fn start_and_stop_de() {
        let _turn = one_at_a_time();
        init_log();
        if languages().is_empty() {
            eprintln!("skipped: no speech grammar language installed");
            return;
        }
        let heard = Arc::new(AtomicU32::new(0));
        let counter = heard.clone();
        let on_heard: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |phrase| {
            eprintln!("heard: {phrase}");
            counter.fetch_add(1, Ordering::SeqCst);
        });
        match VoiceCommands::start("de-DE", &default_phrases("de-DE"), on_heard) {
            Ok(mut voice) => {
                std::thread::sleep(Duration::from_secs(2));
                let t = Instant::now();
                assert!(voice.shutdown(), "voice thread must stop and be joined");
                eprintln!("stopped in {:?}, heard {} command(s)", t.elapsed(), heard.load(Ordering::SeqCst));
                assert!(t.elapsed() < STOP_TIMEOUT);
            }
            Err(e) => {
                eprintln!("voice start failed: {e}");
                assert_eq!(e, MIC_BLOCKED, "only the microphone-blocked error is acceptable here");
            }
        }
    }

    /// Like in the app: voice commands while the game's sound is captured per process.
    #[test]
    fn works_next_to_process_capture() {
        let _turn = one_at_a_time();
        init_log();
        if languages().is_empty() || !crate::proc_audio::supported() {
            eprintln!("skipped");
            return;
        }
        for order in ["capture first", "voice first"] {
            let mut cap = None;
            if order == "capture first" {
                cap = Some(crate::proc_audio::ProcessCapture::start(std::process::id(), Box::new(|_: &[[f32; 2]]| {})).unwrap());
            }
            let voice = VoiceCommands::start("de-DE", &default_phrases("de-DE"), Arc::new(|_| {}));
            if cap.is_none() {
                cap = Some(crate::proc_audio::ProcessCapture::start(std::process::id(), Box::new(|_: &[[f32; 2]]| {})).unwrap());
            }
            std::thread::sleep(Duration::from_millis(1500));
            let t = Instant::now();
            match voice {
                Ok(mut v) => assert!(v.shutdown(), "{order}: voice must stop"),
                Err(e) => assert_eq!(e, MIC_BLOCKED),
            }
            eprintln!("{order}: voice stopped in {:?}", t.elapsed());
            let t = Instant::now();
            cap.unwrap().stop();
            eprintln!("{order}: capture stopped in {:?}", t.elapsed());
        }
    }
}
