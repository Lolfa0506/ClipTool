//! Whether Windows lets ClipTool record a game's window without the yellow border around it.
//!
//! Windows draws that border around a window while a program records it, unless the program may switch it
//! off. Desktop programs may (one switch for all of them). The Store version has a switch of its own under
//! Settings > Privacy & security > Screenshot borders: it needs the capability graphicsCaptureWithoutBorder
//! in its manifest, and the user's yes to Windows' question (`ask`). FFmpeg, which does the recording, runs
//! in the same package: what the user allows ClipTool counts for it. It asks for no border when it starts,
//! so a recording that runs keeps its border until it starts again.

use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::Duration;

use windows::Foundation::AsyncOperationCompletedHandler;
use windows::Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind};
use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;

pub use crate::mic::Access;

/// The page of the Windows settings with the switch.
pub const SETTINGS: &str = "ms-settings:privacy-graphicscapturewithoutborder";

const FAKE: &str = "CLIPTOOL_FAKE_BORDER";
/// The first Windows that can drop the border, and has the setting and the question for it (Windows 11, and
/// Windows Server 2022).
const FIRST_BUILD: u32 = 20348;

/// False on Windows 10: the border cannot be dropped there, there is nothing to allow and nothing to ask.
fn supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| can_drop_the_border(crate::proc_audio::windows_build()))
}

fn can_drop_the_border(build: Option<u32>) -> bool {
    build.is_some_and(|b| b >= FIRST_BUILD)
}

/// What the Windows privacy settings say right now. CLIPTOOL_FAKE_BORDER=allowed|denied|ask pretends it (tests).
/// On a Windows that cannot drop the border it says "allowed": ClipTool has nothing to ask for and nothing to
/// tell the user to do.
pub fn access() -> Access {
    if !supported() && crate::util::test_env(FAKE).is_none() {
        return Access::Allowed;
    }
    crate::mic::read("graphicsCaptureWithoutBorder", "LetAppsAccessGraphicsCaptureWithoutBorder", FAKE)
}

/// Windows' answer, for the log.
fn status_name(status: AppCapabilityAccessStatus) -> &'static str {
    match status {
        AppCapabilityAccessStatus::Allowed => "allowed",
        AppCapabilityAccessStatus::DeniedByUser => "denied by the user",
        AppCapabilityAccessStatus::DeniedBySystem => "denied by the system",
        AppCapabilityAccessStatus::NotDeclaredByApp => "not declared by the app",
        AppCapabilityAccessStatus::UserPromptRequired => "the user has to be asked",
        _ => "unknown",
    }
}

/// Lets Windows ask the user whether ClipTool may record without the border, and does not wait for the answer.
/// To be called on the thread with the windows, like every question of Windows. `then` runs once, on a thread
/// of its own, with the answer in words (see `access` for what counts afterwards), or with the error, also
/// when no answer came within `wait`.
pub fn ask(wait: Duration, then: impl FnOnce(Result<&'static str, String>) + Send + 'static) -> Result<(), String> {
    let op = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
        .map_err(|e| format!("RequestAccessAsync failed: {e}"))?;
    let (tx, rx) = mpsc::channel();
    op.SetCompleted(&AsyncOperationCompletedHandler::new(move |op, _| {
        let answer = match op {
            Some(op) => op.GetResults().map(status_name).map_err(|e| e.to_string()),
            None => Err("no result".to_string()),
        };
        let _ = tx.send(answer);
        Ok(())
    }))
    .map_err(|e| format!("could not wait for Windows' answer: {e}"))?;
    std::thread::Builder::new()
        .name("border question".into())
        .spawn(move || then(rx.recv_timeout(wait).unwrap_or_else(|_| Err("no answer in time".to_string()))))
        .map(|_| ())
        .map_err(|e| format!("could not start a thread: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_answer_has_a_name() {
        assert_eq!(status_name(AppCapabilityAccessStatus::Allowed), "allowed");
        assert_eq!(status_name(AppCapabilityAccessStatus::DeniedByUser), "denied by the user");
        assert_eq!(status_name(AppCapabilityAccessStatus::UserPromptRequired), "the user has to be asked");
        assert_eq!(status_name(AppCapabilityAccessStatus(99)), "unknown");
    }

    /// The test is a desktop program: Windows answers at once, without a question, and changes nothing.
    #[test]
    fn asking_answers() {
        let (tx, rx) = mpsc::channel();
        match ask(Duration::from_secs(30), move |answer| {
            let _ = tx.send(answer);
        }) {
            Ok(()) => {
                let answer = rx.recv_timeout(Duration::from_secs(40)).expect("an answer, or that none came in time");
                eprintln!("border: {answer:?}");
            }
            // (Windows 10 before 2004 does not know the question.)
            Err(e) => eprintln!("skipped: {e}"),
        }
    }

    #[test]
    fn which_windows_can_drop_the_border() {
        assert!(!can_drop_the_border(Some(19045)), "Windows 10 22H2");
        assert!(can_drop_the_border(Some(20348)), "Windows Server 2022");
        assert!(can_drop_the_border(Some(22000)), "the first Windows 11");
        assert!(can_drop_the_border(Some(26200)));
        assert!(!can_drop_the_border(None), "unknown: nothing is asked");
    }

    #[test]
    fn reads_the_settings() {
        // Whatever this PC says: it must be one of the three, and a desktop program is never asked.
        let now = access();
        if crate::util::package_family_name().is_none() {
            assert_ne!(now, Access::Ask);
        }
    }
}
