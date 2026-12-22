//! Plugin "Ventana y Dock": Fragua's window always fills the screen (double-clicking the title
//! bar doesn't shrink it), and optionally macOS's Dock stays hidden (it doesn't come up at the
//! bottom edge); Fragua then shows its own thin Dock strip at the bottom (Finder, the Trash and
//! the open apps).
//!
//! Hiding the Dock is a system setting (`defaults write com.apple.dock autohide…`); the values
//! it had before are kept in `<state>/desktop-dock.json` and put back when the option goes off.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::Window;
use serde::{Deserialize, Serialize};

use super::{Manifest, builtin, spec, spec_off};

pub const ABOUT: &str = r#"## Qué hace
- **Siempre a pantalla completa:** la ventana de Fragua ocupa toda la pantalla (sin entrar al modo pantalla completa de macOS) y el doble clic en la barra de arriba no la achica.
- **Ocultar el Dock:** el Dock de macOS deja de aparecer al llevar el mouse al borde de abajo (es un ajuste del sistema: vale para todas las apps). Abajo, Fragua muestra su propio Dock: una franja delgada con **Finder**, **Papelera** y las apps abiertas (clic para ir a una, × para cerrarla). Con “Siempre a pantalla completa” la ventana usa también el espacio que dejaba el Dock.

Al apagar la opción (o el plugin) el Dock vuelve a como estaba."#;

pub fn manifest() -> Manifest {
    builtin(
        super::DESKTOP,
        "Ventana y Dock",
        "icons/app-desktop.svg",
        "Fragua siempre a pantalla completa y, si quieres, el Dock de macOS oculto (con botones de Finder y Papelera en Fragua).",
        vec![
            spec("always_full", "Siempre a pantalla completa", "La ventana ocupa toda la pantalla y el doble clic en la barra de arriba no la achica."),
            spec_off("hide_dock", "Ocultar el Dock de macOS", "No aparece al llevar el mouse abajo. Fragua muestra abajo una franja con Finder, la Papelera y las apps abiertas."),
        ],
    )
}

pub fn always_full() -> bool {
    super::setting(super::DESKTOP, "always_full")
}

pub fn hide_dock() -> bool {
    super::setting(super::DESKTOP, "hide_dock")
}

/// The title bar was double-clicked: zoom / minimize as macOS says, unless the window is pinned
/// to the whole screen.
pub fn titlebar_double_click(window: &mut Window) {
    if !always_full() {
        window.titlebar_double_click();
    }
}

// ---- Dock ---------------------------------------------------------------------------------------

/// The Dock's settings before Fragua hid it.
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    autohide: bool,
    delay: Option<String>,
}

fn saved_path() -> PathBuf {
    workspace_state::state_dir().join("desktop-dock.json")
}

fn defaults_read(key: &str) -> Option<String> {
    let out = crate::sys::command("/usr/bin/defaults").args(["read", "com.apple.dock", key]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn defaults(args: &[&str]) {
    let _ = crate::sys::command("/usr/bin/defaults").args(args).output();
}

fn restart_dock() {
    let _ = crate::sys::command("/usr/bin/killall").arg("Dock").output();
}

/// Hides or brings back the Dock to match the setting (only touches it on a change).
/// Runs in the background.
pub fn apply_dock() {
    if cfg!(not(target_os = "macos")) {
        return;
    }
    let want = hide_dock();
    std::thread::spawn(move || {
        let path = saved_path();
        let hidden_by_us = path.is_file();
        if want && !hidden_by_us {
            let saved = Saved { autohide: defaults_read("autohide").as_deref() == Some("1"), delay: defaults_read("autohide-delay") };
            if let Ok(json) = serde_json::to_vec(&saved) {
                if std::fs::write(&path, json).is_err() {
                    return;
                }
            }
            defaults(&["write", "com.apple.dock", "autohide", "-bool", "true"]);
            defaults(&["write", "com.apple.dock", "autohide-delay", "-float", "1000"]);
            restart_dock();
        } else if !want && hidden_by_us {
            let saved: Saved = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            defaults(&["write", "com.apple.dock", "autohide", "-bool", if saved.autohide { "true" } else { "false" }]);
            match &saved.delay {
                Some(d) => defaults(&["write", "com.apple.dock", "autohide-delay", "-float", d]),
                None => defaults(&["delete", "com.apple.dock", "autohide-delay"]),
            }
            restart_dock();
            let _ = std::fs::remove_file(&path);
        }
    });
}

/// Shows a Finder window (like clicking it in the Dock: a new one if there's none).
pub fn open_finder() {
    crate::sys::detach(crate::sys::command("/usr/bin/open").args(["-a", "Finder"]));
}

pub fn open_trash() {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    crate::sys::detach(crate::sys::command("/usr/bin/open").arg(home.join(".Trash")));
}

/// Finder's icon as a PNG (converted once from the app's .icns).
pub fn finder_icon() -> Option<PathBuf> {
    let out = workspace_state::state_dir().join("icons").join("finder-128.png");
    if out.is_file() {
        return Some(out);
    }
    let src = "/System/Library/CoreServices/Finder.app/Contents/Resources/Finder.icns";
    let _ = std::fs::create_dir_all(out.parent()?);
    let ok = crate::sys::command("/usr/bin/sips").args(["-s", "format", "png", "-Z", "128", src, "--out"]).arg(&out).output().is_ok_and(|o| o.status.success());
    ok.then_some(out)
}

/// The Dock's own Trash picture (full or empty).
pub fn trash_icon() -> Option<PathBuf> {
    let dir = PathBuf::from("/System/Library/CoreServices/Dock.app/Contents/Resources");
    let names: &[&str] = if trash_full() { &["trashfull2@2x.png", "trashfull@2x.png", "trashfull.png"] } else { &["trashempty2@2x.png", "trashempty@2x.png", "trashempty.png"] };
    names.iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

/// Is there something in the Trash? (Checked at most every few seconds; false when macOS
/// doesn't let Fragua look.)
fn trash_full() -> bool {
    use std::sync::Mutex;
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, full)) = *last
        && at.elapsed() < Duration::from_secs(5)
    {
        return full;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let full = std::fs::read_dir(home.join(".Trash")).is_ok_and(|mut rd| rd.any(|e| e.is_ok_and(|e| e.file_name() != ".DS_Store")));
    *last = Some((Instant::now(), full));
    full
}

// ---- Window -------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[cfg(target_os = "macos")]
unsafe impl objc::Encode for Rect {
    fn encode() -> objc::Encoding {
        unsafe { objc::Encoding::from_str("{CGRect={CGPoint=dd}{CGSize=dd}}") }
    }
}

/// The frame a pinned window takes on `screen`: all of it but the menu bar (and the Dock when
/// it isn't hidden by us).
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
unsafe fn target_frame(screen: *mut objc::runtime::Object) -> Rect {
    use objc::{msg_send, sel, sel_impl};
    unsafe {
        let visible: Rect = msg_send![screen, visibleFrame];
        if hide_dock() {
            // macOS can keep the Dock's strip out of the visible area for a while after it
            // hides (or keep reserving it): take the whole screen below the menu bar.
            let full: Rect = msg_send![screen, frame];
            Rect { x: full.x, y: full.y, w: full.w, h: visible.y + visible.h - full.y }
        } else {
            visible
        }
    }
}

/// Last lines of what the pinning did (`<state>/desktop.log`), to see why a window ended short.
fn log(line: String) {
    use std::io::Write;
    let path = workspace_state::state_dir().join("desktop.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024) {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{ts} {line}");
    }
}

/// AppKit shrinks windows to the screen's visible area on its own (activating, reordering,
/// screen changes), which brings back the Dock's gap: while pinned, Fragua's windows keep the
/// frame they're given. Installed once on the window's class.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn hook_constrain(win: *mut objc::runtime::Object) {
    use objc::runtime::{Class, Object, Sel};
    use objc::{class, sel, sel_impl};
    use std::sync::OnceLock;

    type Constrain = extern "C" fn(&Object, Sel, Rect, *mut Object) -> Rect;
    static SUPER: OnceLock<usize> = OnceLock::new();
    static DONE: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

    extern "C" fn constrain(this: &Object, sel: Sel, frame: Rect, screen: *mut Object) -> Rect {
        if always_full() {
            return frame;
        }
        match SUPER.get() {
            Some(&imp) => {
                let f: Constrain = unsafe { std::mem::transmute(imp) };
                f(this, sel, frame, screen)
            }
            None => frame,
        }
    }

    unsafe {
        let cls = objc::runtime::object_getClass(win) as *mut Class;
        let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
        if cls.is_null() || done.contains(&(cls as usize)) {
            return;
        }
        done.push(cls as usize);
        let sel = sel!(constrainFrameRect:toScreen:);
        // NSWindow's own (the one to fall back on).
        if let Some(m) = class!(NSWindow).instance_method(sel) {
            let _ = SUPER.set(m.implementation() as usize);
        }
        let f: Constrain = constrain;
        let types = std::ffi::CString::new(format!("{}@:{}@", <Rect as objc::Encode>::encode().as_str(), <Rect as objc::Encode>::encode().as_str())).unwrap_or_default();
        let added = objc::runtime::class_addMethod(cls, sel, std::mem::transmute::<Constrain, objc::runtime::Imp>(f), types.as_ptr());
        if !added {
            // The class has its own: replace it (ours falls back to NSWindow's).
            let m = objc::runtime::class_getInstanceMethod(cls, sel);
            if !m.is_null() {
                objc::runtime::method_setImplementation(m as *mut _, std::mem::transmute::<Constrain, objc::runtime::Imp>(f));
            }
        }
    }
}

/// Makes `window` cover its screen (all of it but the menu bar, and the Dock if it shows).
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2 macros
pub fn fill_screen(window: &Window) {
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};

    let Some(view) = crate::video_player::gpui_view(window) else { return };
    unsafe {
        let win: *mut Object = msg_send![view, window];
        if win.is_null() {
            return;
        }
        hook_constrain(win);
        // macOS's own full screen (its own space) already fills it.
        let mask: u64 = msg_send![win, styleMask];
        if mask & (1 << 14) != 0 {
            return;
        }
        let screen: *mut Object = msg_send![win, screen];
        if screen.is_null() {
            return;
        }
        let target = target_frame(screen);
        let frame: Rect = msg_send![win, frame];
        let close = |a: f64, b: f64| (a - b).abs() < 1.;
        if close(frame.x, target.x) && close(frame.y, target.y) && close(frame.w, target.w) && close(frame.h, target.h) {
            return;
        }
        let _: () = msg_send![win, setFrame: target display: true];
        let after: Rect = msg_send![win, frame];
        log(format!("fill {frame:?} -> {target:?} = {after:?} hide_dock={}", hide_dock()));
    }
}

#[cfg(not(target_os = "macos"))]
pub fn fill_screen(_: &Window) {}

// ---- Open apps (instead of the Dock) -------------------------------------------------------------

/// An app with a window in the Dock (regular app), other than Fragua.
#[derive(Clone, Debug, PartialEq)]
pub struct RunningApp {
    pub pid: i32,
    pub name: String,
    pub icon: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
mod apps {
    use std::path::PathBuf;

    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};

    use super::RunningApp;

    type Id = *mut Object;

    fn string(s: Id) -> String {
        crate::plugins::browser::webview::rust_string(s)
    }

    fn by_pid(pid: i32) -> Id {
        unsafe { msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid] }
    }

    /// The app's icon as a PNG, cached per bundle (and its version).
    fn icon(app: Id, key: &str) -> Option<PathBuf> {
        let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        let out = workspace_state::state_dir().join("icons").join("apps").join(format!("{safe}-128.png"));
        if out.is_file() {
            return Some(out);
        }
        std::fs::create_dir_all(out.parent()?).ok()?;
        unsafe {
            let img: Id = msg_send![app, icon];
            if img.is_null() {
                return None;
            }
            #[repr(C)]
            struct Size {
                w: f64,
                h: f64,
            }
            unsafe impl objc::Encode for Size {
                fn encode() -> objc::Encoding {
                    unsafe { objc::Encoding::from_str("{CGSize=dd}") }
                }
            }
            let copy: Id = msg_send![img, copy];
            let _: () = msg_send![copy, setSize: Size { w: 64., h: 64. }];
            let tiff: Id = msg_send![copy, TIFFRepresentation];
            let _: () = msg_send![copy, release];
            if tiff.is_null() {
                return None;
            }
            let rep: Id = msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff];
            if rep.is_null() {
                return None;
            }
            let props: Id = msg_send![class!(NSDictionary), dictionary];
            // NSBitmapImageFileTypePNG
            let png: Id = msg_send![rep, representationUsingType: 4u64 properties: props];
            if png.is_null() {
                return None;
            }
            // The TIFF keeps every size of the icon (up to 1024 px): write it, then shrink it.
            let big = out.with_extension("big.png");
            let path = crate::plugins::browser::webview::ns_string(&big.to_string_lossy());
            let ok: bool = msg_send![png, writeToFile: path atomically: true];
            if !ok {
                return None;
            }
            let ok = crate::sys::command("/usr/bin/sips").args(["-Z", "128"]).arg(&big).arg("--out").arg(&out).output().is_ok_and(|o| o.status.success());
            let _ = std::fs::remove_file(&big);
            ok.then_some(out)
        }
    }

    /// Main thread only.
    pub fn list() -> Vec<RunningApp> {
        let me = std::process::id() as i32;
        let mut out = Vec::new();
        objc::rc::autoreleasepool(|| unsafe {
            let ws: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let apps: Id = msg_send![ws, runningApplications];
            let n: usize = msg_send![apps, count];
            for i in 0..n {
                let app: Id = msg_send![apps, objectAtIndex: i];
                // NSApplicationActivationPolicyRegular: the ones the Dock shows.
                let policy: i64 = msg_send![app, activationPolicy];
                let pid: i32 = msg_send![app, processIdentifier];
                let terminated: bool = msg_send![app, isTerminated];
                if policy != 0 || pid == me || terminated {
                    continue;
                }
                let name = string(msg_send![app, localizedName]);
                let bundle = string(msg_send![app, bundleIdentifier]);
                // Finder has its own button.
                if bundle == "com.apple.finder" {
                    continue;
                }
                let url: Id = msg_send![app, bundleURL];
                let modified = if url.is_null() {
                    0
                } else {
                    let p = string(msg_send![url, path]);
                    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
                };
                let key = if bundle.is_empty() { name.clone() } else { format!("{bundle}-{modified}") };
                let icon = icon(app, &key);
                out.push(RunningApp { pid, name, icon });
            }
        });
        out
    }

    /// Fragua's own icon (the app's, as the Dock shows it).
    pub fn own_icon() -> Option<PathBuf> {
        let me = std::process::id() as i32;
        objc::rc::autoreleasepool(|| {
            let app = by_pid(me);
            (!app.is_null()).then(|| icon(app, "fragua-self")).flatten()
        })
    }

    pub fn activate(pid: i32) {
        let app = by_pid(pid);
        if !app.is_null() {
            // NSApplicationActivateAllWindows
            let _: bool = unsafe { msg_send![app, activateWithOptions: 1u64] };
        }
    }

    /// Asks the app to quit (it may ask to save first).
    pub fn quit(pid: i32) {
        let app = by_pid(pid);
        if !app.is_null() {
            let _: bool = unsafe { msg_send![app, terminate] };
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod apps {
    use super::RunningApp;
    pub fn list() -> Vec<RunningApp> {
        Vec::new()
    }
    pub fn own_icon() -> Option<std::path::PathBuf> {
        None
    }
    pub fn activate(_: i32) {}
    pub fn quit(_: i32) {}
}

pub use apps::{activate as activate_app, list as running_apps, own_icon as fragua_icon, quit as quit_app};

/// A Fragua window (one project) in the Dock strip.
#[derive(Clone, PartialEq)]
pub struct ProjectWindow {
    pub window: gpui::AnyWindowHandle,
    pub name: String,
    pub current: bool,
}
