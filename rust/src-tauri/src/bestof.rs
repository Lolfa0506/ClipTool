//! "Best-of der Woche": once a week, a montage of the best clips of the past week.
//!
//! Candidates are favorites and auto clips (file names like "VALORANT_..._4K.mp4"). They are
//! ranked by favorite and kill label, the best ones that fit into a few minutes are joined in
//! the order they were recorded. Which weeks are done is kept in bestof.json.

use std::path::{Path, PathBuf};

use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::config;

/// Longest result and the most clips in it.
const MAX_TOTAL_S: f64 = 240.0;
const MAX_CLIPS: usize = 12;
/// Clips longer than this are skipped (long "last 2 minutes" clips would fill the montage).
const MAX_CLIP_S: f64 = 90.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub path: PathBuf,
    /// Unix time the clip was recorded.
    pub date: i64,
    pub score: u32,
    pub duration: f64,
}

/// Points for a kill label: the best word in it counts, every extra one adds a little.
fn label_score(label: &str) -> u32 {
    let words: Vec<u32> = label
        .split(|c: char| c == '-' || c == '_' || c == ' ')
        .map(|w| match w.to_lowercase().as_str() {
            "ace" | "pentakill" => 50,
            "clutch" => 45,
            "4k" | "quadrakill" => 40,
            "knife" => 35,
            "3k" | "triplekill" => 30,
            "2k" | "doublekill" => 20,
            "1k" | "kill" => 10,
            _ => 0,
        })
        .filter(|&s| s > 0)
        .collect();
    match words.iter().max() {
        Some(&best) => best + 5 * (words.len() as u32 - 1),
        None => 0,
    }
}

/// Exports, trims and edits made from a clip (they repeat the original).
pub fn is_derived(stem: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)_(discord|hochformat|vertical|schnitt|trim|bearbeitet|edit|gif)\d*$").unwrap());
    re.is_match(stem)
}

/// Videos the app makes from several clips, named like a clip of a game of their own: montages
/// ("Montage_..."), best-ofs ("Best-of_...") and recaps ("Rückblick_..." or "Recap_...", after the
/// language). `game` comes from the file name (see `describe` in main.rs).
pub fn is_made_by_app_game(game: &str) -> bool {
    let game = game.to_lowercase();
    ["montage", "best-of", "rückblick", "recap"].iter().any(|g| game == *g)
}

/// Score of a clip, or None if it is not a candidate: favorites always are; otherwise only
/// original auto clips. `game`/`rest` come from the file name (see `describe` in main.rs).
pub fn score(game: &str, stem: &str, rest: &str, favorite: bool) -> Option<u32> {
    if is_made_by_app_game(game) {
        return None;
    }
    let label = label_score(rest);
    if favorite {
        return Some(100 + label);
    }
    (label > 0 && !is_derived(stem)).then_some(label)
}

/// The best candidates that fit, in recording order. None if fewer than two.
pub fn pick(mut all: Vec<Candidate>) -> Option<Vec<Candidate>> {
    all.retain(|c| c.duration >= 1.0 && c.duration <= MAX_CLIP_S);
    all.sort_by(|a, b| b.score.cmp(&a.score).then(a.date.cmp(&b.date)));
    let mut chosen = Vec::new();
    let mut total = 0.0;
    for c in all {
        if chosen.len() >= MAX_CLIPS {
            break;
        }
        if total + c.duration > MAX_TOTAL_S {
            continue;
        }
        total += c.duration;
        chosen.push(c);
    }
    if chosen.len() < 2 {
        return None;
    }
    chosen.sort_by_key(|c| c.date);
    Some(chosen)
}

/// The last finished week before `now`: ("2026-W47", week number, Monday 00:00, next Monday 00:00).
pub fn previous_week(now: chrono::DateTime<Local>) -> (String, u32, i64, i64) {
    let today = now.date_naive();
    let this_monday = today - Duration::days(today.weekday().num_days_from_monday() as i64);
    let monday = this_monday - Duration::days(7);
    let iso = monday.iso_week();
    (format!("{}-W{:02}", iso.year(), iso.week()), iso.week(), local_ts(monday), local_ts(this_monday))
}

fn local_ts(day: NaiveDate) -> i64 {
    Local.from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|d| d.timestamp()).unwrap_or(0)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Done {
    weeks: Vec<String>,
}

fn done_file() -> PathBuf {
    config::app_dir().join("bestof.json")
}

/// Done in this run of the app (should the file not be writable).
static DONE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn is_done(week: &str) -> bool {
    if DONE.lock().unwrap().iter().any(|w| w == week) {
        return true;
    }
    let done = std::fs::read_to_string(done_file()).ok().and_then(|s| serde_json::from_str::<Done>(&s).ok())
        .map(|d| d.weeks.iter().any(|w| w == week))
        .unwrap_or(false);
    if done {
        DONE.lock().unwrap().push(week.to_string()); // (asked every minute)
    }
    done
}

pub fn mark_done(week: &str) {
    DONE.lock().unwrap().push(week.to_string());
    let mut d: Done = std::fs::read_to_string(done_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    if !d.weeks.iter().any(|w| w == week) {
        d.weeks.push(week.to_string());
    }
    let keep = d.weeks.len().saturating_sub(20);
    d.weeks.drain(..keep);
    let _ = std::fs::create_dir_all(config::app_dir());
    let _ = crate::util::write_atomic(&done_file(), serde_json::to_string_pretty(&d).unwrap_or_default().as_bytes());
}

/// File name for a best-of made now: "Best-of_2026-11-30_10-15-00_Woche 47.mp4".
pub fn file_name(label: &str) -> String {
    let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S");
    format!("Best-of_{stamp}_{}.mp4", crate::util::safe_filename(label))
}

pub fn paths(list: &[Candidate]) -> Vec<PathBuf> {
    list.iter().map(|c| c.path.clone()).collect()
}

/// True if `p` is a video inside the clip folder (not a screenshot).
pub fn is_clip(root: &Path, p: &Path) -> bool {
    p.parent() == Some(root) && p.extension().map(|e| e.eq_ignore_ascii_case("mp4")).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, date: i64, score: u32, duration: f64) -> Candidate {
        Candidate { path: PathBuf::from(name), date, score, duration }
    }

    #[test]
    fn scores_follow_labels_and_favorites() {
        assert_eq!(score("VALORANT", "VALORANT_x_Ace", "Ace", false), Some(50));
        assert_eq!(score("CS2", "cs2_x_3K-Knife", "3K-Knife", false), Some(40));
        assert_eq!(score("LoL", "x_Pentakill", "Pentakill", false), Some(50));
        assert_eq!(score("VALORANT", "VALORANT_x", "", false), None);
        assert_eq!(score("VALORANT", "VALORANT_x", "", true), Some(100));
        assert_eq!(score("VALORANT", "VALORANT_x_4K_schnitt", "4K schnitt", false), None);
        assert_eq!(score("VALORANT", "VALORANT_x_4K_schnitt", "4K schnitt", true), Some(140));
        assert_eq!(score("Montage", "Montage_x", "", true), None);
        assert_eq!(score("Best-of", "Best-of_x_Woche 47", "Woche 47", true), None);
        assert_eq!(score("Rückblick", "Rückblick_x_VALORANT", "VALORANT", true), None);
        assert_eq!(score("Recap", "Recap_x", "", true), None);
    }

    #[test]
    fn montages_best_ofs_and_recaps_are_made_by_the_app() {
        for game in ["Montage", "montage", "Best-of", "BEST-OF", "Rückblick", "RÜCKBLICK", "Recap", "recap"] {
            assert!(is_made_by_app_game(game), "{game}");
        }
        for game in ["VALORANT", "CS2", "", "Montage 2", "Recaps", "Best of"] {
            assert!(!is_made_by_app_game(game), "{game}");
        }
    }

    #[test]
    fn pick_takes_the_best_that_fit() {
        let all = vec![c("a", 1, 10, 20.0), c("b", 2, 50, 30.0), c("c", 3, 100, 200.0), c("d", 4, 40, 15.0),
                       c("e", 5, 30, 230.0), c("f", 6, 30, 0.5)];
        // c and e are too long, f is too short; the rest comes in recording order.
        let got: Vec<_> = pick(all).unwrap().into_iter().map(|c| c.path).collect();
        assert_eq!(got, ["a", "b", "d"].map(PathBuf::from).to_vec());
        assert_eq!(pick(vec![c("a", 1, 50, 20.0)]), None);
    }

    #[test]
    fn previous_week_is_monday_to_monday() {
        let sunday = Local.with_ymd_and_hms(2026, 11, 29, 20, 0, 0).unwrap();
        let (key, week, from, to) = previous_week(sunday);
        assert_eq!((key.as_str(), week), ("2026-W47", 47));
        assert_eq!(to - from, 7 * 86_400);
        let monday = Local.with_ymd_and_hms(2026, 11, 30, 0, 5, 0).unwrap();
        assert_eq!(previous_week(monday).0, "2026-W48");
    }
}
