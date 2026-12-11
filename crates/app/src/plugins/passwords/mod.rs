//! Plugin "Contraseñas": a password manager on top of the macOS Keychain, off by default.
//!
//! * `vault`: accounts (JSON) + passwords (Keychain).
//! * `auth`: Touch ID before every fill, reveal, copy or edit.
//! * `ax`: login fields in any app (Accessibility), typing into them.
//! * `popup`: the floating suggestion / picker and the "save this password?" prompt.
//! * `browser`: notices logins sent in Chromium browsers (to offer saving them).
//! * `import`: from Brave / Chrome / CSV.
//! * `page`: the plugin page in Fragua (list, search, edit, import).
//!
//! A background thread polls the focused element of the app in front (cheap when it doesn't
//! change) and tells the main thread when a login field gets or loses focus.

#[cfg_attr(not(target_os = "macos"), path = "auth_stub.rs")]
pub mod auth;
#[cfg_attr(not(target_os = "macos"), path = "ax_stub.rs")]
pub mod ax;
pub mod browser;
pub mod import;
pub mod page;
pub mod popup;
pub mod vault;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::App;

use super::{Manifest, builtin, spec};

pub const ABOUT: &str = r#"## Qué hace
Guarda tus usuarios y contraseñas en el **Llavero** de macOS y los rellena donde inicies
sesión: el Navegador de Fragua, Brave, Chrome, Safari y apps de escritorio.

- Al hacer clic en un campo de usuario o contraseña aparece una burbuja con las cuentas de
  ese sitio (o de esa app). Eliges una, pones la **huella** y Fragua escribe usuario y
  contraseña.
- **⌘⇧\\** abre el buscador de cuentas desde cualquier app: rellena el campo enfocado, o
  copia la contraseña (se borra del portapapeles en 45 s) si no hay campo.
- En el Navegador de Fragua, Brave y Chrome, al iniciar sesión con una cuenta nueva te pregunta si quieres
  guardarla (o actualizarla si cambió).
- Aquí abajo ves, buscas, creas y editas cuentas. Ver, copiar, editar o borrar una
  contraseña pide **Touch ID** cada vez.
- Importa lo que ya tienes guardado en Brave o Chrome, o un CSV (Contraseñas de Apple,
  1Password, Bitwarden…).

## Privacidad
Las contraseñas van solo al Llavero (nunca a archivos ni a internet). En
`passwords.json` quedan el nombre, el usuario y los sitios. Claude y el MCP no tienen
acceso.

## Permisos
- **Accesibilidad** (para ver el campo enfocado y escribir en él).
- En Chrome: menú **Ver › Opciones para desarrolladores › Permitir JavaScript desde Apple
  Events** para ofrecer guardar al iniciar sesión (en Brave ya está si usas su botón)."#;

pub fn manifest() -> Manifest {
    let mut m = builtin(
        super::PASSWORDS,
        "Contraseñas",
        "icons/key.svg",
        "Gestor de contraseñas con el Llavero de macOS y Touch ID: rellena usuario y contraseña en Brave, Chrome y apps de escritorio.",
        vec![
            spec("auto_suggest", "Sugerir al enfocar un campo", "Burbuja con tus cuentas al hacer clic en un campo de usuario o contraseña"),
            spec("global_hotkey", "Atajo global ⌘⇧\\", "Buscador de cuentas desde cualquier app"),
            spec("offer_save", "Ofrecer guardar al iniciar sesión", "En el Navegador de Fragua, Brave y Chrome, pregunta si guardar o actualizar la contraseña"),
        ],
    );
    m.default_enabled = false;
    m
}

/// Bumped when the vault changes from outside the page (save prompt): the page reloads.
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// No suggestions until then (while filling, focus moves between the form's fields).
static SUPPRESS_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

pub fn suppress(d: Duration) {
    if let Ok(mut s) = SUPPRESS_UNTIL.lock() {
        *s = Some(Instant::now() + d);
    }
}

pub(crate) fn suppressed() -> bool {
    SUPPRESS_UNTIL.lock().ok().and_then(|s| *s).is_some_and(|t| Instant::now() < t)
}

/// An account to open in the page's editor (from the "+ Nueva" of the picker).
pub(crate) static PREFILL: Mutex<Option<vault::Entry>> = Mutex::new(None);

/// Bring Fragua forward on the plugin page (with a new account prefilled).
pub fn open_in_fragua(prefill: Option<vault::Entry>, cx: &mut App) {
    if let Some(e) = prefill
        && let Ok(mut p) = PREFILL.lock()
    {
        *p = Some(e);
        changed();
    }
    use crate::workspace::{Workspace, workspace_windows};
    let target = cx.active_window().and_then(|w| w.downcast::<Workspace>()).or_else(|| workspace_windows(cx).first().copied());
    if let Some(w) = target {
        let _ = w.update(cx, |ws, window, cx| {
            ws.open_plugin_page(super::PASSWORDS, window, cx);
            window.activate_window();
        });
    }
    cx.activate(true);
}

enum Event {
    Focus(Option<ax::Field>),
    Capture(browser::Capture),
}

pub fn init(cx: &mut App) {
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
    std::thread::Builder::new().name("passwords-watch".into()).spawn(move || watch(tx)).ok();
    cx.spawn(async move |cx| {
        while let Some(ev) = rx.next().await {
            let r = cx.update(|cx| match ev {
                Event::Focus(f) => popup::on_focus(f, cx),
                Event::Capture(c) => popup::on_capture(c, cx),
            });
            if r.is_err() {
                break;
            }
        }
    })
    .detach();

    // ⌘⇧\ (kVK_ANSI_Backslash = 42), held only while the plugin and its switch are on, so the
    // combination stays free for other apps otherwise.
    let (press_tx, mut presses) = futures::channel::mpsc::unbounded::<()>();
    cx.spawn(async move |cx| {
        let mut held: Option<crate::hotkey::Registered> = None;
        loop {
            let want = super::setting(super::PASSWORDS, "global_hotkey");
            match (want, held.is_some()) {
                (true, false) => match crate::hotkey::register_ref(42, crate::hotkey::CMD_KEY | crate::hotkey::SHIFT_KEY, "⌘⇧\\") {
                    Ok((mut rx, r)) => {
                        held = Some(r);
                        let tx = press_tx.clone();
                        cx.background_executor()
                            .spawn(async move {
                                while rx.next().await.is_some() {
                                    let _ = tx.unbounded_send(());
                                }
                            })
                            .detach();
                    }
                    Err(e) => {
                        crate::startup_log(&format!("passwords hotkey: {e}"));
                        // Taken by another app: try again later.
                        cx.background_executor().timer(Duration::from_secs(60)).await;
                    }
                },
                (false, true) => {
                    if let Some(r) = held.take() {
                        crate::hotkey::unregister(r);
                    }
                }
                _ => {}
            }
            cx.background_executor().timer(Duration::from_secs(2)).await;
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while presses.next().await.is_some() {
            if !super::setting(super::PASSWORDS, "global_hotkey") {
                continue;
            }
            let (field, front) = cx.background_executor().spawn(async { (ax::focused_field(), ax::frontmost().map(|(_, b, n)| (b, n))) }).await;
            if cx.update(|cx| popup::on_hotkey(field, front, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Diagnostics (never usernames or passwords) in `<state dir>/logs/passwords.log`.
pub(crate) fn log(line: &str) {
    use std::io::Write;
    let dir = workspace_state::state_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("passwords.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{ts} {line}");
    }
}

/// Polls the focused element of the app in front.
fn watch(tx: futures::channel::mpsc::UnboundedSender<Event>) {
    let mut last: Option<ax::El> = None;
    let mut showing = false;
    // Chromium browsers where a login field was focused lately → read back sent logins.
    let mut armed: Vec<(&'static str, Instant)> = Vec::new();
    let mut last_drain = Instant::now();
    let mut tracker = browser::Tracker::default();
    let mut was: Option<(bool, bool)> = None;
    loop {
        let state = (super::enabled(super::PASSWORDS), ax::trusted());
        if was != Some(state) {
            was = Some(state);
            log(&format!("enabled={} accessibility={}", state.0, state.1));
        }
        let on = state.0 && state.1;
        if !on {
            if showing {
                showing = false;
                let _ = tx.unbounded_send(Event::Focus(None));
            }
            last = None;
            std::thread::sleep(Duration::from_millis(1500));
            continue;
        }
        std::thread::sleep(Duration::from_millis(300));
        let auto = super::setting(super::PASSWORDS, "auto_suggest");
        let save = super::setting(super::PASSWORDS, "offer_save");
        let focus = ax::focused();
        match focus {
            None => {
                last = None;
                if showing {
                    showing = false;
                    let _ = tx.unbounded_send(Event::Focus(None));
                }
            }
            Some(f) if last.as_ref() == Some(&f.el) => {}
            Some(f) => {
                last = Some(f.el.clone());
                let desc = format!("focus {} role={} subrole={}", f.bundle, f.el.role(), f.el.subrole());
                let field = ax::classify(f);
                log(&format!("{desc} login={} host={:?}", field.is_some(), field.as_ref().and_then(|f| f.host.clone())));
                if let Some(fl) = &field
                    && save
                    && let Some(app) = ax::js_browser(&fl.bundle)
                {
                    browser::hook(app);
                    armed.retain(|(a, _)| *a != app);
                    armed.push((app, Instant::now()));
                }
                if suppressed() {
                    continue;
                }
                match field {
                    Some(fl) if auto => {
                        showing = true;
                        let _ = tx.unbounded_send(Event::Focus(Some(fl)));
                    }
                    _ if showing => {
                        showing = false;
                        let _ = tx.unbounded_send(Event::Focus(None));
                    }
                    _ => {}
                }
            }
        }
        // A login sent in the browser in front.
        armed.retain(|(_, t)| t.elapsed() < Duration::from_secs(300));
        if save
            && !armed.is_empty()
            && (tracker.busy()
                || armed.iter().any(|(_, t)| t.elapsed() < Duration::from_secs(120))
                || last_drain.elapsed() > Duration::from_millis(1200))
            && let Some((_, bundle, _)) = ax::frontmost()
            && let Some(app) = ax::js_browser(&bundle)
            && armed.iter().any(|(a, _)| *a == app)
        {
            last_drain = Instant::now();
            if let Some(c) = tracker.poll(app) {
                let _ = tx.unbounded_send(Event::Capture(c));
            }
        }
    }
}
