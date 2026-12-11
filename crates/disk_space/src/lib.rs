//! Disk space: find what fills the disk and what can go.
//!
//! * [`scan`]: folder sizes (one bounded walk, no watchers), biggest children of a folder, and
//!   the search for regenerable folders under the project roots.
//! * [`rules`]: what a folder is (Rust `target`, `node_modules`, pip / npm / Gradle caches, …),
//!   how safe it is to remove and how it comes back.
//! * [`advice`]: the prompt that asks Claude about a folder no rule knows, and its answer. Only
//!   names, sizes and dates go into the prompt, never file contents.
//! * [`remove`]: deletion with a guard against roots (drive, home, system folders).
//!
//! UI-agnostic: the app runs these on a background thread and shows the results.

pub mod advice;
pub mod remove;
pub mod rules;
pub mod scan;

pub use rules::{Action, Kind, Safety};
pub use scan::{Entry, Finding};

/// `1536` → `"1.5 KB"`; binary units, one decimal under 100.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else if v < 100.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

#[cfg(test)]
pub(crate) mod testdir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh folder under the system temp dir, removed on drop.
    pub struct TestDir(pub PathBuf);

    impl TestDir {
        pub fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!("disk_space_test_{}_{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TestDir(p)
        }

        pub fn file(&self, rel: &str, bytes: usize) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, vec![b'x'; bytes]).unwrap();
            p
        }

        pub fn dir(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(&p).unwrap();
            p
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::human_size;

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(22 * 1024 * 1024 * 1024), "22.0 GB");
        assert_eq!(human_size(300 * 1024 * 1024), "300 MB");
    }
}
