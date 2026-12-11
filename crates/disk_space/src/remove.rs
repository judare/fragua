//! Deleting what the user picked, with a guard: drive roots and mount points, the home folder,
//! the user's standard folders, app data, credentials and the OS folders can never be removed
//! from here, whatever the UI asks.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use crate::rules::Places;

/// macOS and Windows file systems ignore case by default: `/users/ana/LIBRARY` is `~/Library`.
const FOLD_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// The path as comparable pieces: prefix, root, then each name (case-folded where the file
/// system ignores case). `.` is dropped; `..` never gets here ([`refuse`] rejects it first).
fn parts(p: &Path) -> Vec<String> {
    p.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| {
            let s = match c {
                Component::RootDir => "/".to_string(),
                c => c.as_os_str().to_string_lossy().into_owned(),
            };
            if FOLD_CASE { s.to_lowercase() } else { s }
        })
        .collect()
}

/// Names under the home folder that hold the user's files or settings.
const STANDARD: [&str; 10] = ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos", "Movies", "AppData", "OneDrive", "Library"];
/// Credentials under the home folder: neither they nor anything inside can be removed.
const SECRETS: [&str; 5] = [".ssh", ".gnupg", ".aws", ".kube", "Library/Keychains"];
/// Top-level folders of a drive that belong to the OS (or hold every user, or mount others).
const SYSTEM_TOP: [&str; 34] = [
    "Windows", "Program Files", "Program Files (x86)", "ProgramData", "Users", "System Volume Information", "Recovery", "System", "Applications", "Library", "Volumes",
    "private", "usr", "bin", "sbin", "etc", "var", "opt", "tmp", "cores", "dev", "nix", "home", "root", "boot", "lib", "lib64", "mnt", "media", "proc", "run", "snap", "srv", "sys",
];

/// Of [`SYSTEM_TOP`], those whose direct children are also off limits (mounted volumes, other
/// users, the OS's own trees).
const SYSTEM_TWO: [&str; 18] = ["Windows", "Users", "System", "Volumes", "private", "usr", "bin", "sbin", "etc", "var", "opt", "dev", "nix", "home", "mnt", "media", "boot", "proc"];

/// Folders that can't be removed, nor anything containing them.
fn protected(places: &Places) -> Vec<PathBuf> {
    let home = &places.home;
    let mut v = vec![places.local_data.clone(), places.app_data.clone(), PathBuf::from("/Users/Shared")];
    v.extend(places.drives.iter().cloned());
    if !home.as_os_str().is_empty() {
        v.push(home.clone());
        v.extend([".config", "Library/Application Support", "Library/Caches", "Library/Preferences", "Library/Mobile Documents"].iter().map(|n| home.join(n)));
        v.extend(SECRETS.iter().map(|n| home.join(n)));
    }
    // Windows can move Documents and Desktop into OneDrive (`%OneDrive%\Documents`).
    #[cfg(windows)]
    for var in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Some(od) = std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from) {
            v.extend(STANDARD.iter().map(|n| od.join(n)));
            v.push(od);
        }
    }
    v.retain(|p| !p.as_os_str().is_empty());
    v
}

fn name_is(n: Option<&OsStr>, names: &[&str]) -> bool {
    n.and_then(OsStr::to_str).is_some_and(|n| names.iter().any(|s| if FOLD_CASE { s.eq_ignore_ascii_case(n) } else { *s == n }))
}

/// Why `path` must not be removed, or `None` when it may.
pub fn refuse(path: &Path, places: &Places) -> Option<&'static str> {
    if !path.is_absolute() {
        return Some("La ruta no es absoluta.");
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Some("La ruta contiene `..`.");
    }
    let names: Vec<&OsStr> = path.components().filter_map(|c| if let Component::Normal(n) = c { Some(n) } else { None }).collect();
    if names.is_empty() {
        return Some("Es la raíz de una unidad.");
    }
    let me = parts(path);
    let home = parts(&places.home);
    let is_home = !places.home.as_os_str().is_empty() && me == home;
    if is_home || (!places.home.as_os_str().is_empty() && home.starts_with(&me)) {
        return Some("Es tu carpeta de usuario o la contiene.");
    }
    if !places.home.as_os_str().is_empty() && SECRETS.iter().any(|s| me.starts_with(&parts(&places.home.join(s)))) {
        return Some("Guarda claves o credenciales.");
    }
    if protected(places).iter().any(|p| parts(p).starts_with(&me)) {
        return Some("Es una carpeta del sistema o la contiene.");
    }
    // `/usr`, `C:\Windows`, `/Applications`…, and for the OS's own trees one level below too
    // (`/usr/local`, `/Volumes/Disco`, `/Users/otro`, `C:\Windows\System32`).
    if (names.len() == 1 && name_is(Some(names[0]), &SYSTEM_TOP)) || (names.len() == 2 && name_is(Some(names[0]), &SYSTEM_TWO)) {
        return Some("Es una carpeta del sistema.");
    }
    // The user's standard folders, also inside OneDrive (`~/OneDrive/Documents`).
    let parent = path.parent().map(parts);
    let under_home = parent.as_ref().is_some_and(|p| *p == home);
    let under_onedrive = path.parent().is_some_and(|p| p.parent().is_some_and(|pp| parts(pp) == home) && p.file_name().and_then(OsStr::to_str).is_some_and(|n| n.to_lowercase().starts_with("onedrive")));
    if (under_home || under_onedrive) && name_is(path.file_name(), &STANDARD) {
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
    if parts(path) == parts(&places.temp) {
        // Outside Windows the temp folder holds live sockets and locks of running programs,
        // and the OS cleans it: never emptied from here.
        if !cfg!(windows) {
            return Err("El sistema limpia esta carpeta solo.".into());
        }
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
        assert!(refuse(&home.join("AppData").join("Roaming"), &p).is_some());
        assert!(refuse(&root.join("Windows"), &p).is_some());
        assert!(refuse(Path::new("relative/target"), &p).is_some());
        assert!(refuse(&home.join("x").join("..").join("Documents"), &p).is_some());
        assert!(refuse(&home.join("OneDrive - Acme").join("Documents"), &p).is_some());
        assert!(refuse(&home.join("repos").join("app").join("target"), &p).is_none());
        assert!(refuse(&home.join("Downloads").join("old.iso"), &p).is_none());
        assert!(refuse(&home.join("AppData").join("Local").join("pip"), &p).is_none());
    }

    #[test]
    fn credentials_and_config_are_refused() {
        let home = if cfg!(windows) { PathBuf::from(r"C:\Users\ana") } else { PathBuf::from("/Users/ana") };
        let p = places(&home);
        for rel in [".ssh", ".gnupg", ".aws", ".kube", ".config", "Library", "Library/Keychains", "Library/Application Support"] {
            assert!(refuse(&home.join(rel), &p).is_some(), "{rel}");
        }
        assert!(refuse(&home.join(".ssh").join("id_old"), &p).is_some(), "inside credentials");
        assert!(refuse(&home.join("Library").join("Keychains").join("x.db"), &p).is_some());
        assert!(refuse(&home.join(".config").join("someapp").join("cache"), &p).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn system_trees_volumes_and_drives_are_refused() {
        let mut p = places(Path::new("/Users/ana"));
        p.drives = vec![PathBuf::from("/"), PathBuf::from("/Volumes/Backup"), PathBuf::from("/mnt/data/disk")];
        for bad in ["/Volumes", "/Volumes/Backup", "/Volumes/Otro", "/private", "/opt", "/opt/homebrew", "/sbin", "/usr/local", "/Users", "/Users/Shared", "/Users/bob", "/mnt/data", "/mnt/data/disk", "/Applications", "/Library"] {
            assert!(refuse(Path::new(bad), &p).is_some(), "{bad}");
        }
        assert!(refuse(Path::new("/Volumes/Backup/old/target"), &p).is_none());
        assert!(refuse(Path::new("/Applications/Big.app"), &p).is_none());
        assert!(refuse(Path::new("/mnt/data/disk/proj/node_modules"), &p).is_none());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn guard_ignores_case_where_the_file_system_does() {
        let home = if cfg!(windows) { PathBuf::from(r"C:\Users\ana") } else { PathBuf::from("/Users/ana") };
        let p = places(&home);
        let upper = PathBuf::from(home.to_string_lossy().to_uppercase());
        assert!(refuse(&upper, &p).is_some());
        assert!(refuse(&upper.join("DOCUMENTS"), &p).is_some());
        assert!(refuse(&upper.join(".SSH").join("id_rsa"), &p).is_some());
        assert!(refuse(&upper.join("appdata").join("LOCAL"), &p).is_some());
        assert!(refuse(&home.join("library").join("keychains"), &p).is_some());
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

    #[cfg(windows)]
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

    #[cfg(not(windows))]
    #[test]
    fn temp_folder_is_left_to_the_os() {
        let t = TestDir::new();
        let p = Places { temp: t.dir("tmp"), ..places(&t.path().join("home")) };
        t.file("tmp/live.sock", 1);
        assert!(delete(&p.temp, &p).is_err());
        assert!(p.temp.join("live.sock").exists());
    }
}
