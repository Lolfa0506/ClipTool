//! Numbers for the statistics page: clips per week, kills per game, storage, best clip.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone};
use serde::Serialize;

/// One file of the clip folder, as the statistics need it.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: String,
    pub title: String,
    pub game: String,
    /// Unix time it was recorded.
    pub date: i64,
    pub size: u64,
    pub duration: Option<f64>,
    pub image: bool,
    pub favorite: bool,
    /// Export, trim, edit, montage or best-of (not a recording of its own).
    pub derived: bool,
    /// Best-of score (see bestof.rs), if it is a candidate.
    pub score: Option<u32>,
    /// Kill labels from the file name ("ace", "4k", "3k", "2k", "1k", "knife").
    pub kills: Vec<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Kills {
    pub ace: u32,
    pub k4: u32,
    pub k3: u32,
    pub k2: u32,
    pub k1: u32,
    pub knife: u32,
}

impl Kills {
    fn add(&mut self, k: &str) {
        match k {
            "ace" => self.ace += 1,
            "4k" => self.k4 += 1,
            "3k" => self.k3 += 1,
            "2k" => self.k2 += 1,
            "1k" => self.k1 += 1,
            "knife" => self.knife += 1,
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Week {
    pub year: i32,
    pub week: u32,
    /// Monday 00:00 (unix time).
    pub from: i64,
    pub clips: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GameStat {
    pub game: String,
    pub clips: u32,
    pub size: u64,
    pub kills: Kills,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Best {
    pub path: String,
    pub title: String,
    pub date: i64,
    pub score: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Stats {
    /// Own recordings (no exports, montages or best-ofs).
    pub clips: u32,
    pub screenshots: u32,
    pub favorites: u32,
    /// Everything in the clip folder, in bytes.
    pub size: u64,
    /// Length of all recordings whose length is known, in minutes.
    pub minutes: f64,
    pub this_week: u32,
    pub last_week: u32,
    /// The last 8 weeks, oldest first.
    pub weeks: Vec<Week>,
    pub kills: Kills,
    /// Most clips first.
    pub games: Vec<GameStat>,
    /// Best clip of this month.
    pub best: Option<Best>,
}

/// Kill labels in the part of the title after the game ("Ace", "3K-Knife", "Pentakill" ...).
pub fn kill_labels(rest: &str) -> Vec<&'static str> {
    rest.split(|c: char| c == '-' || c == '_' || c == ' ' || c == '·')
        .filter_map(|w| match w.trim().to_lowercase().as_str() {
            "ace" | "pentakill" => Some("ace"),
            "4k" | "quadrakill" => Some("4k"),
            "3k" | "triplekill" => Some("3k"),
            "2k" | "doublekill" => Some("2k"),
            "1k" | "kill" => Some("1k"),
            "knife" => Some("knife"),
            _ => None,
        })
        .collect()
}

fn monday(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

fn local_ts(d: NaiveDate) -> i64 {
    Local.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|t| t.timestamp()).unwrap_or(0)
}

pub fn compute(entries: &[Entry], now: chrono::DateTime<Local>) -> Stats {
    let today = now.date_naive();
    let this_monday = monday(today);
    let weeks_from: Vec<NaiveDate> = (0..8).rev().map(|k| this_monday - Duration::weeks(k)).collect();
    let mut weeks: Vec<Week> = weeks_from
        .iter()
        .map(|d| Week { year: d.iso_week().year(), week: d.iso_week().week(), from: local_ts(*d), clips: 0 })
        .collect();
    let month_start = local_ts(today.with_day(1).unwrap_or(today));
    let mut s = Stats {
        clips: 0, screenshots: 0, favorites: 0, size: 0, minutes: 0.0, this_week: 0, last_week: 0,
        weeks: Vec::new(), kills: Kills::default(), games: Vec::new(), best: None,
    };
    let mut games: BTreeMap<String, GameStat> = BTreeMap::new();
    for e in entries {
        s.size += e.size;
        if e.favorite {
            s.favorites += 1;
        }
        let g = games.entry(e.game.clone()).or_insert_with(|| GameStat {
            game: e.game.clone(), clips: 0, size: 0, kills: Kills::default(),
        });
        g.size += e.size;
        if e.image {
            s.screenshots += 1;
            continue;
        }
        if let (Some(score), true) = (e.score, e.date >= month_start) {
            let better = s.best.as_ref().map(|b| (score, e.date) > (b.score, b.date)).unwrap_or(true);
            if better {
                s.best = Some(Best { path: e.path.clone(), title: e.title.clone(), date: e.date, score });
            }
        }
        if e.derived {
            continue;
        }
        s.clips += 1;
        g.clips += 1;
        s.minutes += e.duration.unwrap_or(0.0) / 60.0;
        for k in &e.kills {
            s.kills.add(k);
            g.kills.add(k);
        }
        if let Some(w) = weeks.iter_mut().rev().find(|w| e.date >= w.from) {
            if e.date < w.from + 7 * 86_400 + 3600 {
                w.clips += 1;
            }
        }
    }
    s.this_week = weeks.last().map(|w| w.clips).unwrap_or(0);
    s.last_week = weeks.get(weeks.len().wrapping_sub(2)).map(|w| w.clips).unwrap_or(0);
    s.minutes = (s.minutes * 10.0).round() / 10.0;
    s.weeks = std::mem::take(&mut weeks);
    let mut list: Vec<GameStat> = games.into_values().filter(|g| g.clips > 0 || g.size > 0).collect();
    list.sort_by(|a, b| b.clips.cmp(&a.clips).then(b.size.cmp(&a.size)).then(a.game.cmp(&b.game)));
    s.games = list;
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(game: &str, date: i64, kills: &[&'static str], derived: bool, score: Option<u32>) -> Entry {
        Entry {
            path: format!("{game}-{date}.mp4"), title: game.into(), game: game.into(), date, size: 1000,
            duration: Some(30.0), image: false, favorite: score.map(|s| s >= 100).unwrap_or(false), derived, score,
            kills: kills.to_vec(),
        }
    }

    #[test]
    fn labels() {
        assert_eq!(kill_labels("3K-Knife"), vec!["3k", "knife"]);
        assert_eq!(kill_labels("Pentakill"), vec!["ace"]);
        assert!(kill_labels("hochformat").is_empty());
    }

    #[test]
    fn counts() {
        // Wednesday 2026-11-25 12:00 local.
        let now = Local.with_ymd_and_hms(2026, 11, 25, 12, 0, 0).unwrap();
        let t = |d: u32, h: u32| Local.with_ymd_and_hms(2026, 11, d, h, 0, 0).unwrap().timestamp();
        let mut img = e("VALORANT", t(24, 9), &[], false, None);
        img.image = true;
        let list = vec![
            e("VALORANT", t(24, 20), &["ace"], false, Some(50)),
            e("VALORANT", t(22, 20), &["4k"], false, Some(40)), // Sunday: last week
            e("CS2", t(25, 10), &["3k", "knife"], false, Some(35)),
            e("VALORANT", t(24, 21), &[], true, None), // export: not counted as a clip
            e("CS2", t(2, 10), &[], false, Some(120)), // favorite this month
            e("", t(10, 10), &[], false, None),
            img,
        ];
        let s = compute(&list, now);
        assert_eq!((s.clips, s.screenshots, s.size), (5, 1, 7000));
        assert_eq!((s.this_week, s.last_week), (2, 1));
        assert_eq!(s.weeks.len(), 8);
        assert_eq!(s.weeks.last().unwrap().week, 48);
        assert_eq!(s.weeks.iter().map(|w| w.clips).sum::<u32>(), 5);
        assert_eq!(s.kills, Kills { ace: 1, k4: 1, k3: 1, knife: 1, ..Default::default() });
        assert_eq!(s.games[0].game, "VALORANT");
        assert_eq!((s.games[0].clips, s.games[0].size), (2, 4000));
        assert_eq!(s.best.as_ref().unwrap().score, 120);
        assert_eq!(s.minutes, 2.5);
    }
}
