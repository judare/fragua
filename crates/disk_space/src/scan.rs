//! Folder sizes and the search for regenerable folders.
//!
//! Plain `read_dir` walks with an explicit stack shared by a few threads, cancellable
//! through an `AtomicBool`. Symlinks and Windows junctions are counted as themselves and never
//! followed: `AppData` and old Windows profiles are full of junctions that point back up the
//! tree, and following them would count folders twice (or loop).

use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::SystemTime;

use crate::rules::{self, Kind, Places, Safety};

/// Size of a folder (or file) and what is in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
    pub is_dir: bool,
    /// Last modification of anything inside.
    pub newest: Option<SystemTime>,
}

impl Entry {
    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.path.display().to_string())
    }
}

/// A folder a rule recognised, with its size.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub entry: Entry,
    pub kind: Kind,
}

impl Finding {
    pub fn safety(&self) -> Safety {
        self.kind.safety()
    }
}

fn is_link(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Bytes actually stored: on Unix the allocated blocks (sparse files, emulator disks), the
/// logical length elsewhere.
fn stored_bytes(meta: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks() * 512
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

/// Threads for one measurement: disk reads overlap well on SSDs; more than 8 only adds
/// contention.
fn workers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8)
}

/// Bytes, files and newest modification counted by one worker.
#[derive(Default)]
struct Tally {
    bytes: u64,
    files: u64,
    newest: Option<SystemTime>,
}

/// Total size of `path`. Unreadable entries are skipped. Returns what was counted so far if
/// `cancel` is set. Folders are walked by several threads sharing one stack: a worker that
/// finds no folder to take waits until the others push more or all are done.
pub fn measure(path: &Path, cancel: &AtomicBool) -> Entry {
    let mut out = Entry { path: path.to_path_buf(), ..Default::default() };
    let Ok(meta) = std::fs::symlink_metadata(path) else { return out };
    out.newest = meta.modified().ok();
    if !meta.is_dir() || is_link(&meta) {
        out.bytes = stored_bytes(&meta);
        out.files = 1;
        return out;
    }
    out.is_dir = true;
    // (folders to read, workers reading one right now)
    let shared = (Mutex::new((vec![path.to_path_buf()], 0usize)), Condvar::new());
    let tallies: Vec<Tally> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers()).map(|_| s.spawn(|| walk_worker(&shared, cancel))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    for t in tallies {
        out.bytes += t.bytes;
        out.files += t.files;
        out.newest = out.newest.max(t.newest);
    }
    out
}

fn walk_worker(shared: &(Mutex<(Vec<PathBuf>, usize)>, Condvar), cancel: &AtomicBool) -> Tally {
    let (lock, cv) = shared;
    let mut t = Tally::default();
    loop {
        let dir = {
            let Ok(mut g) = lock.lock() else { return t };
            loop {
                if cancel.load(Ordering::Relaxed) {
                    cv.notify_all();
                    return t;
                }
                if let Some(d) = g.0.pop() {
                    g.1 += 1;
                    break d;
                }
                if g.1 == 0 {
                    cv.notify_all();
                    return t;
                }
                let Ok(next) = cv.wait(g) else { return t };
                g = next;
            }
        };
        let mut found = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let Ok(m) = e.metadata() else { continue };
                if m.is_dir() && !is_link(&m) {
                    found.push(e.path());
                    continue;
                }
                t.bytes += stored_bytes(&m);
                t.files += 1;
                if let Ok(time) = m.modified() {
                    t.newest = t.newest.max(Some(time));
                }
            }
        }
        if let Ok(mut g) = lock.lock() {
            g.0.extend(found);
            g.1 -= 1;
        }
        cv.notify_all();
    }
}

/// The direct children of `dir`, each measured, biggest first. `on_progress` gets the
/// children measured so far (for a live list).
pub fn children(dir: &Path, cancel: &AtomicBool, mut on_progress: impl FnMut(&[Entry])) -> Vec<Entry> {
    let mut list: Vec<Entry> = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return list };
    for e in rd.flatten() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        list.push(measure(&e.path(), cancel));
        list.sort_by_key(|e| std::cmp::Reverse(e.bytes));
        on_progress(&list);
    }
    list
}

/// Regenerable folders under `roots`, down to `max_depth` levels. A recognised folder is
/// measured and not walked into (`node_modules` inside `node_modules` is part of the first).
pub fn find_in_projects(roots: &[PathBuf], max_depth: usize, cancel: &AtomicBool, mut on_found: impl FnMut(Finding)) {
    // A root inside another root would be walked twice.
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().filter(|r| !roots.iter().any(|o| o != *r && r.starts_with(o))).map(|r| (r.clone(), 0)).collect();
    stack.dedup();
    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if !m.is_dir() || is_link(&m) {
                continue;
            }
            let p = e.path();
            if let Some(kind) = rules::classify_dir(&p) {
                let entry = measure(&p, cancel);
                if entry.bytes > 0 {
                    on_found(Finding { entry, kind });
                }
            } else if depth < max_depth && !rules::skip_walk_dir(&p) {
                stack.push((p, depth + 1));
            }
        }
    }
}

/// The well-known folders of this user and drives that exist, measured.
pub fn find_known(places: &Places, cancel: &AtomicBool, mut on_found: impl FnMut(Finding)) {
    for (path, kind) in places.known_folders() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let entry = measure(&path, cancel);
        if entry.bytes > 0 {
            on_found(Finding { entry, kind });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    #[test]
    fn measure_adds_every_file() {
        let t = TestDir::new();
        t.file("a.bin", 1000);
        t.file("sub/b.bin", 500);
        t.file("sub/deeper/c.bin", 24);
        let e = measure(t.path(), &AtomicBool::new(false));
        assert_eq!(e.files, 3);
        assert!(e.is_dir);
        // Logical sizes on Windows, allocated blocks on Unix (≥ logical).
        assert!(e.bytes >= 1524, "{e:?}");
        assert!(e.newest.is_some());
    }

    #[test]
    fn children_are_sorted_biggest_first() {
        let t = TestDir::new();
        t.file("small/x", 10);
        t.file("big/x", 100_000);
        t.file("mid.bin", 20_000);
        let mut calls = 0;
        let list = children(t.path(), &AtomicBool::new(false), |_| calls += 1);
        let names: Vec<_> = list.iter().map(Entry::name).collect();
        assert_eq!(names, ["big", "mid.bin", "small"]);
        assert_eq!(calls, 3);
    }

    #[test]
    fn projects_scan_stops_at_recognised_folders() {
        let t = TestDir::new();
        t.file("proj/Cargo.toml", 1);
        t.file("proj/target/debug/app.exe", 5000);
        t.file("proj/web/package.json", 1);
        t.file("proj/web/package-lock.json", 1);
        t.file("proj/web/node_modules/lib/index.js", 3000);
        t.file("proj/web/node_modules/lib/package.json", 1);
        t.file("proj/web/node_modules/lib/node_modules/dep/x.js", 100);
        t.file("proj/src/main.rs", 50);
        let mut found = Vec::new();
        find_in_projects(&[t.path().to_path_buf()], 4, &AtomicBool::new(false), |f| found.push(f));
        found.sort_by_key(|f| f.entry.path.clone());
        let kinds: Vec<_> = found.iter().map(|f| f.kind).collect();
        assert_eq!(kinds, [Kind::RustTarget, Kind::NodeModules], "{found:?}");
        assert_eq!(found[1].entry.files, 3, "nested node_modules counted inside the outer one");
    }

    #[test]
    fn projects_scan_respects_depth_and_skips_git() {
        let t = TestDir::new();
        t.file("a/b/c/Cargo.toml", 1);
        t.file("a/b/c/target/x", 10);
        t.file(".git/Cargo.toml", 1);
        t.file(".git/target/x", 10);
        let mut n = 0;
        find_in_projects(&[t.path().to_path_buf()], 1, &AtomicBool::new(false), |_| n += 1);
        assert_eq!(n, 0);
        find_in_projects(&[t.path().to_path_buf()], 3, &AtomicBool::new(false), |_| n += 1);
        assert_eq!(n, 1, "found under a/b/c, never inside .git");
    }

    #[test]
    fn cancel_stops_early() {
        let t = TestDir::new();
        t.file("x/y", 10);
        let e = measure(t.path(), &AtomicBool::new(true));
        assert_eq!(e.files, 0);
    }
}
