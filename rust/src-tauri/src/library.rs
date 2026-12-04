//! Favorites and tags of clips (library.json in %APPDATA%\ClipTool) and automatic cleanup.
//! Entries are keyed by the path relative to the clip folder, e.g. "VALORANT_....mp4" or
//! "Screenshots\\VALORANT_....png".

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::config::{self, Config};
use crate::util;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Library {
    favorites: BTreeSet<String>,
    tags: BTreeMap<String, Vec<String>>,
    /// Marker times (seconds into the clip) set with the marker hotkey while recording.
    markers: BTreeMap<String, Vec<f64>>,
    /// Exports that already carry the watermark (exports made from them get no second one).
    marked: BTreeSet<String>,
}

static LIB: OnceLock<Mutex<Library>> = OnceLock::new();

fn file() -> PathBuf {
    config::app_dir().join("library.json")
}

/// Nobody knows which clips are favorites: nothing is deleted automatically.
static UNKNOWN: AtomicBool = AtomicBool::new(false);

fn lib() -> &'static Mutex<Library> {
    LIB.get_or_init(|| {
        Mutex::new(match util::load_json(&file()) {
            util::Loaded::Good(l) => l,
            util::Loaded::Missing => Library::default(),
            util::Loaded::Broken => {
                UNKNOWN.store(true, Ordering::SeqCst);
                Library::default()
            }
        })
    })
}

fn save(l: &Library) {
    let _ = std::fs::create_dir_all(config::app_dir());
    if let Err(e) = util::write_atomic(&file(), serde_json::to_string_pretty(l).unwrap_or_default().as_bytes()) {
        log::warn!("library: {e}");
    }
}

/// False if the list of favorites was lost (now or in the last 30 days): nothing may happen to clips just
/// because they are none.
pub fn favorites_known() -> bool {
    lib();
    let lost = file().with_file_name("library.json.bad").metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok())
        .is_some_and(|a| a < std::time::Duration::from_secs(30 * 86_400));
    !lost && !UNKNOWN.load(Ordering::SeqCst)
}

pub fn key(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned()
}

pub fn is_favorite(k: &str) -> bool {
    lib().lock().unwrap().favorites.contains(k)
}

pub fn tags(k: &str) -> Vec<String> {
    lib().lock().unwrap().tags.get(k).cloned().unwrap_or_default()
}

pub fn markers(k: &str) -> Vec<f64> {
    lib().lock().unwrap().markers.get(k).cloned().unwrap_or_default()
}

pub fn set_markers(k: &str, mut times: Vec<f64>) {
    times.retain(|t| t.is_finite() && *t >= 0.0);
    times.sort_by(|a, b| a.total_cmp(b));
    let mut l = lib().lock().unwrap();
    if times.is_empty() {
        l.markers.remove(k);
    } else {
        l.markers.insert(k.to_string(), times);
    }
    save(&l);
}

pub fn is_marked(k: &str) -> bool {
    lib().lock().unwrap().marked.contains(k)
}

pub fn set_marked(k: &str) {
    let mut l = lib().lock().unwrap();
    if l.marked.insert(k.to_string()) {
        save(&l);
    }
}

pub fn set_favorite(k: &str, on: bool) {
    let mut l = lib().lock().unwrap();
    if on {
        l.favorites.insert(k.to_string());
    } else {
        l.favorites.remove(k);
    }
    save(&l);
}

pub fn set_tags(k: &str, tags: Vec<String>) {
    let mut l = lib().lock().unwrap();
    let clean: Vec<String> = tags.into_iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    if clean.is_empty() {
        l.tags.remove(k);
    } else {
        l.tags.insert(k.to_string(), clean);
    }
    save(&l);
}

/// Keep favorite, tags and markers when a clip is renamed.
pub fn renamed(old: &str, new: &str) {
    let mut l = lib().lock().unwrap();
    if l.favorites.remove(old) {
        l.favorites.insert(new.to_string());
    }
    if let Some(t) = l.tags.remove(old) {
        l.tags.insert(new.to_string(), t);
    }
    if let Some(m) = l.markers.remove(old) {
        l.markers.insert(new.to_string(), m);
    }
    if l.marked.remove(old) {
        l.marked.insert(new.to_string());
    }
    save(&l);
    crate::perflog::renamed(old, new);
}

pub fn removed(k: &str) {
    removed_all(&[k.to_string()]);
}

/// Several at once (the file is written once).
pub fn removed_all(keys: &[String]) {
    let mut l = lib().lock().unwrap();
    let mut known = false;
    for k in keys {
        known |= l.favorites.remove(k);
        known |= l.tags.remove(k).is_some();
        known |= l.markers.remove(k).is_some();
        known |= l.marked.remove(k);
        crate::perflog::removed(k);
    }
    if known {
        save(&l);
    }
}

/// All clips and screenshots: (path, size, modified unix time).
pub fn files(root: &Path) -> Vec<(PathBuf, u64, i64)> {
    let mut out = Vec::new();
    for (dir, ext) in [(root.to_path_buf(), "mp4"), (root.join("Screenshots"), "png")] {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                // (Names with a dot in front: being written right now.)
                if !p.extension().map(|x| x.eq_ignore_ascii_case(ext)).unwrap_or(false) || e.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                if let Ok(m) = e.metadata() {
                    let mt = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64).unwrap_or(0);
                    out.push((p, m.len(), mt));
                }
            }
        }
    }
    out
}

/// Older than `days` days at `now` (unix times; 0 days: never). A file whose time is not known (0: it could not be
/// read, or lies before 1970) never is.
fn too_old(mtime: i64, now: i64, days: u32) -> bool {
    days > 0 && mtime > 0 && now - mtime > days as i64 * 86_400
}

/// Move old clips to the recycle bin: older than `cleanup_days`, then the oldest until the
/// folder is below `cleanup_max_gb`. Favorites are never touched. Returns (count, bytes).
pub fn cleanup(cfg: &Config) -> (usize, u64) {
    if cfg.cleanup_days == 0 && cfg.cleanup_max_gb == 0 {
        return (0, 0);
    }
    let root = PathBuf::from(&cfg.output_dir);
    // Without a recycle bin (network drive, stick, turned off) the clips would be gone for good, and without
    // the list of favorites these, too.
    let bin = util::recycle_bin_limit(&root);
    let (Some(bin), true) = (bin, favorites_known()) else {
        log::warn!("cleanup: skipped (no recycle bin, or favorites unknown)");
        return (0, 0);
    };
    let mut all = files(&root);
    all.sort_by_key(|f| if f.2 > 0 { f.2 } else { i64::MAX }); // oldest first (one of unknown age last)
    let now = chrono::Local::now().timestamp();
    let mut total: u64 = all.iter().map(|f| f.1).sum();
    let limit = cfg.cleanup_max_gb as u64 * 1_000_000_000;
    let (mut count, mut freed) = (0usize, 0u64);
    let mut gone = Vec::new();
    for (path, size, mtime) in all {
        let k = key(&root, &path);
        if is_favorite(&k) {
            continue;
        }
        let old = too_old(mtime, now, cfg.cleanup_days);
        let too_big = limit > 0 && total > limit;
        if !(old || too_big) {
            continue;
        }
        // What does not fit into the recycle bin, Windows would delete for good. Whether it can go or not: the
        // others must not go in its place.
        total = total.saturating_sub(size);
        if size < bin && util::move_to_recycle_bin(&path, false) {
            gone.push(k);
            count += 1;
            freed += size;
        }
    }
    removed_all(&gone);
    if count > 0 {
        log::info!("cleanup: {count} files, {freed} bytes to the recycle bin");
    }
    (count, freed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_counts_as_old() {
        let (now, day) = (1_800_000_000, 86_400);
        assert!(too_old(now - 31 * day, now, 30));
        assert!(!too_old(now - 29 * day, now, 30));
        assert!(!too_old(now - 999 * day, now, 0), "0 days: no cleanup by age");
        // A time that could not be read is not "1970".
        assert!(!too_old(0, now, 30));
    }
}
