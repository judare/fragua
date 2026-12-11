//! Deleting what the user picked, with a guard: drive roots, the home folder, the user's
//! standard folders and the OS folders can never be removed from here, whatever the UI asks.

use std::path::{Component, Path};

use crate::rules::Places;

/// Why `path` must not be removed, or `None` when it may.
pub fn refuse(path: &Path, places: &Places) -> Option<&'static str> {
    if !path.is_absolute() {
        return Some("La ruta no es absoluta.");
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Some("La ruta contiene `..`.");
    }
    let normal = path.components().filter(|c| matches!(c, Component::Normal(_))).count();
    if normal == 0 {
        return Some("Es la raíz de una unidad.");
    }
    let home = &places.home;
    if !home.as_os_str().is_empty() && (home.starts_with(path) || path == home) {
        return Some("Es tu carpeta de usuario o la contiene.");
    }
    if path == places.local_data {
        return Some("Es una carpeta del sistema.");
    }
    let first = path.components().find_map(|c| if let Component::Normal(n) = c { n.to_str() } else { None }).unwrap_or("");
    if normal == 1 && matches!(first, "Windows" | "Program Files" | "Program Files (x86)" | "ProgramData" | "Users" | "System" | "usr" | "bin" | "etc" | "var" | "Applications" | "Library") {
        return Some("Es una carpeta del sistema.");
    }
    let standard = ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos", "Movies", "AppData", "OneDrive", "Library"];
    if path.parent() == Some(home.as_path()) && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| standard.contains(&n)) {
        return Some("Es una carpeta estándar de tu usuario.");
    }
    None
}

/// Delete `path` for good (build output and caches: they come back by themselves). Files in
/// use are skipped; the count of what could not be removed is returned.
pub fn delete(path: &Path, places: &Places) -> Result<u64, String> {
    if let Some(why) = refuse(path, places) {
        return Err(why.into());
    }
    if path == places.temp {
        // The temp folder itself stays; only its contents go, and busy files are left behind.
        let mut failed = 0;
        for e in std::fs::read_dir(path).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            let r = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            if r.is_err() {
                failed += 1;
            }
        }
        return Ok(failed);
    }
    std::fs::remove_dir_all(path).map(|_| 0).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::path::PathBuf;

    fn places(home: &Path) -> Places {
        Places { home: home.to_path_buf(), local_data: home.join("AppData").join("Local"), app_data: home.join("AppData").join("Roaming"), temp: home.join("AppData").join("Local").join("Temp"), drives: vec![] }
    }

    #[test]
    fn roots_home_and_standard_folders_are_refused() {
        let home = if cfg!(windows) { PathBuf::from(r"C:\Users\ana") } else { PathBuf::from("/Users/ana") };
        let p = places(&home);
        let root = if cfg!(windows) { PathBuf::from(r"C:\") } else { PathBuf::from("/") };
        assert!(refuse(&root, &p).is_some());
        assert!(refuse(&home, &p).is_some());
        assert!(refuse(home.parent().unwrap(), &p).is_some());
        assert!(refuse(&home.join("Downloads"), &p).is_some());
        assert!(refuse(&home.join("AppData").join("Local"), &p).is_some());
        assert!(refuse(&root.join("Windows"), &p).is_some());
        assert!(refuse(Path::new("relative/target"), &p).is_some());
        assert!(refuse(&home.join("x").join("..").join("Documents"), &p).is_some());
        assert!(refuse(&home.join("repos").join("app").join("target"), &p).is_none());
        assert!(refuse(&home.join("Downloads").join("old.iso"), &p).is_none());
    }

    #[test]
    fn delete_removes_a_build_folder() {
        let t = TestDir::new();
        let target = t.dir("proj/target");
        t.file("proj/target/debug/a", 10);
        let p = places(&t.path().join("home"));
        assert_eq!(delete(&target, &p), Ok(0));
        assert!(!target.exists());
        assert!(t.path().join("proj").exists());
    }

    #[test]
    fn temp_folder_is_emptied_not_removed() {
        let t = TestDir::new();
        let home = t.dir("home");
        let p = places(&home);
        std::fs::create_dir_all(&p.temp).unwrap();
        std::fs::write(p.temp.join("a.tmp"), b"x").unwrap();
        std::fs::create_dir_all(p.temp.join("d")).unwrap();
        assert_eq!(delete(&p.temp, &p), Ok(0));
        assert!(p.temp.is_dir());
        assert_eq!(std::fs::read_dir(&p.temp).unwrap().count(), 0);
    }
}
