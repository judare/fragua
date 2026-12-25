//! Floating "Ask Claude" button inside Brave. While Brave is the front app, the active tab gets
//! a small draggable button (JS injected through AppleScript, like the element picker; no
//! extension). It opens a box to write a prompt and pick the project; Fragua then opens a new
//! Claude Code terminal with it. A second, smaller button inspects: the user clicks an element
//! (same picker as the terminal's Inspect button), then the box asks for the project and sends
//! the element's context and screenshot path with the prompt.
//!
//! The page and the app talk through `window.__jtOut`: the page queues messages, a background
//! thread drains them about once a second (works on any page, whatever its CSP).
//!
//! On/off is the "brave-fab" plugin (checked on every poll, so toggling applies live).
//! Settings: `<state dir>/brave-fab.json`
//! `{"model": "sonnet", "rules": [{"d": "bemovil.net", "p": "bemovil"}], "corner": {"r": 20, "b": 90}}`
//! `corner` is the button's distance from the bottom-right corner of the page (it stays anchored
//! there when the window is resized); the older `pos` (left/top) is converted by the page.
//! A rule sends pages of that domain (and its subdomains) to that project id by default.
//! `exclude` lists domains (and their subdomains) where the button is never injected (pages
//! that break with JavaScript from Apple Events, like chatgpt.com); the ✕ in the box adds one.
//! `model` (sonnet, opus or haiku) is the one preselected in the box; the last one picked there
//! is saved here.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::App;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FAB_JS: &str = include_str!("../../../assets/brave_fab.js");
const TARGET: &str = "active tab of front window";
/// How long after turning the plugin off (or launching with it off) open tabs get cleaned up.
const CLEANUP: Duration = Duration::from_secs(10 * 60);
const DESTROY_JS: &str = "(function(){if(window.__jtFabDestroy){window.__jtFabDestroy();window.__jtFabDestroy=null;}return '';})()";

/// Where the button lives: Brave's active tab (never Fragua's own browser: there Claude gets
/// the page as IDE context instead).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tgt {
    Brave,
}

impl Tgt {
    /// The browser in front, if any.
    fn front() -> Option<Tgt> {
        brave_frontmost().then_some(Tgt::Brave)
    }

    fn js(self, code: &str) -> Result<String, String> {
        match self {
            Tgt::Brave => crate::brave::js_in(TARGET, code),
        }
    }

    fn url(self) -> Result<String, String> {
        match self {
            Tgt::Brave => crate::brave::active_url(TARGET),
        }
    }

    fn pick(self) -> Result<Option<crate::brave::Pick>, String> {
        match self {
            Tgt::Brave => crate::brave::pick_element(Duration::from_secs(180)),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Rule {
    /// Domain; matches itself and its subdomains.
    d: String,
    /// Project id.
    p: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
struct Pos {
    x: i64,
    y: i64,
}

/// Distance from the right and bottom edges of the page.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
struct Corner {
    r: i64,
    b: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    model: String,
    rules: Vec<Rule>,
    /// Domains (and subdomains) where no JavaScript is injected.
    exclude: Vec<String>,
    corner: Option<Corner>,
    /// Old left/top position (before `corner`); only read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pos: Option<Pos>,
}

const MODELS: [&str; 3] = ["sonnet", "opus", "haiku"];

fn valid_model(m: &str) -> Option<String> {
    MODELS.contains(&m).then(|| m.to_string())
}

impl Default for Config {
    fn default() -> Self {
        let rule = |d: &str, p: &str| Rule { d: d.into(), p: p.into() };
        Config { model: "sonnet".into(), rules: vec![rule("bemovil.net", "bemovil"), rule("talkia.co", "employees"), rule("blokay.com", "blokay")], exclude: vec!["chatgpt.com".into()], corner: None, pos: None }
    }
}

/// Does `url`'s host equal one of `domains` or is it a subdomain of one?
fn excluded(url: &str, domains: &[String]) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
    domains.iter().map(|d| d.trim().trim_start_matches('.').to_ascii_lowercase()).filter(|d| !d.is_empty()).any(|d| host == d || host.ends_with(&format!(".{d}")))
}

fn config_path() -> PathBuf {
    workspace_state::state_dir().join("brave-fab.json")
}

fn load_config() -> Config {
    match std::fs::read(config_path()) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(_) => {
            // First run: write the defaults so the rules can be edited.
            let cfg = Config::default();
            save_config(&cfg);
            cfg
        }
    }
}

fn save_config(cfg: &Config) {
    let path = config_path();
    if let Ok(json) = serde_json::to_vec_pretty(cfg) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(tmp, path);
        }
    }
}

/// Inspect requested from the terminal's Inspect button: `Some(project id to preselect)`.
static INSPECT_REQUEST: std::sync::Mutex<Option<Option<String>>> = std::sync::Mutex::new(None);

/// Ask the Brave plugin to run the inspector and then show the page's launcher (project, model,
/// description). False when the plugin is off (the caller falls back to its own flow).
pub fn request_inspect(cx: &App) -> bool {
    if !crate::plugins::enabled(crate::plugins::BRAVE_FAB) {
        return false;
    }
    use crate::workspace::{Workspace, workspace_windows};
    let project = cx
        .active_window()
        .and_then(|w| w.downcast::<Workspace>())
        .and_then(|w| w.read(cx).ok().and_then(|ws| ws.active_project_id().map(str::to_string)))
        .or_else(|| workspace_windows(cx).first().and_then(|w| w.read(cx).ok().and_then(|ws| ws.active_project_id().map(str::to_string))));
    if let Ok(mut r) = INSPECT_REQUEST.lock() {
        *r = Some(project);
    }
    true
}

/// Run the picker in the active tab and open the launcher on the element (`project`
/// preselects the project). The picked element waits in `pending` for the send.
/// `ensure` (re)injects the button when the tab doesn't have it yet (after the pick: in Fragua
/// the pick may bring another tab to the front).
fn inspect(t: Tgt, pending: &mut Option<crate::brave::Pick>, project: Option<&str>, ensure: &dyn Fn(Tgt)) {
    *pending = None;
    let _ = t.js("(function(){if(window.__jtFabHide)window.__jtFabHide();return '';})()");
    match t.pick() {
        Ok(Some(pick)) => {
            ensure(t);
            let label = pick.summary.lines().next().unwrap_or_default().to_string();
            let call = format!("(function(){{if(window.__jtFabInspected)window.__jtFabInspected({},{});return '';}})()", serde_json::json!(label), serde_json::json!(project.unwrap_or("")));
            let _ = t.js(&call);
            *pending = Some(pick);
        }
        // Cancelled, timed out or failed: bring the buttons back.
        _ => {
            let _ = t.js("(function(){if(window.__jtFabShow)window.__jtFabShow();return '';})()");
        }
    }
}

/// A prompt written in the page, ready to open in a Claude terminal.
struct Job {
    project: Option<String>,
    prompt_file: PathBuf,
    model: String,
}

pub fn init(cx: &mut App) {
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Job>();
    std::thread::spawn(move || run(tx));
    cx.spawn(async move |cx| {
        while let Some(job) = rx.next().await {
            if cx.update(|cx| dispatch(job, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Open the prompt in the window that has its project (else the front window).
fn dispatch(job: Job, cx: &mut App) {
    use crate::workspace::{Workspace, workspace_windows};
    let wins = workspace_windows(cx);
    let target = job
        .project
        .as_deref()
        .and_then(|id| wins.iter().find(|w| w.read(cx).is_ok_and(|ws| ws.active_project_id() == Some(id))).copied())
        .or_else(|| cx.active_window().and_then(|w| w.downcast::<Workspace>()))
        .or_else(|| wins.first().copied());
    let Some(target) = target else { return };
    let _ = target.update(cx, |ws, window, cx| {
        ws.open_brave_prompt(job.project, job.prompt_file, job.model, window, cx);
        window.activate_window();
    });
    cx.activate(true);
}

fn run(tx: futures::channel::mpsc::UnboundedSender<Job>) {
    let mut cfg = load_config();
    let mut projects = project_list();
    let mut loaded = Instant::now();
    // While off, keep removing the button from tabs that still have it (they had it injected
    // before), for a while after turning off or launching; then stop touching Brave.
    let mut was_on = true;
    let mut cleanup_until = Instant::now() + CLEANUP;
    // Element picked with the inspect button, waiting for the project (sent along with the prompt).
    let mut pending: Option<crate::brave::Pick> = None;
    loop {
        std::thread::sleep(Duration::from_millis(800));
        let on = crate::plugins::enabled(crate::plugins::BRAVE_FAB);
        if was_on && !on {
            cleanup_until = Instant::now() + CLEANUP;
        }
        was_on = on;
        if !on {
            if Instant::now() < cleanup_until
                && let Some(t) = Tgt::front()
                && !t.url().is_ok_and(|u| excluded(&u, &cfg.exclude))
            {
                let _ = t.js(DESTROY_JS);
            }
            continue;
        }
        let request = INSPECT_REQUEST.lock().ok().and_then(|mut r| r.take());
        // From the terminal's Inspect button: in Brave.
        let target = match request {
            Some(_) => Some(Tgt::Brave),
            None => Tgt::front(),
        };
        let Some(t) = target else { continue };
        if loaded.elapsed() > Duration::from_secs(10) {
            let (corner, pos, model) = (cfg.corner, cfg.pos, cfg.model.clone());
            cfg = load_config();
            // Changed in the page since the file was read: keep the newest.
            cfg.corner = corner.or(cfg.corner);
            cfg.pos = if cfg.corner.is_some() { None } else { pos.or(cfg.pos) };
            cfg.model = valid_model(&model).unwrap_or(cfg.model);
            projects = project_list();
            loaded = Instant::now();
        }
        let ver = version(&cfg, &projects);
        let cfg_json = {
            serde_json::json!({
                "ver": ver,
                "model": cfg.model,
                "projects": projects.iter().map(|p| serde_json::json!({"id": p.id, "name": p.name, "icon": p.icon})).collect::<Vec<_>>(),
                "rules": cfg.rules,
                "corner": cfg.corner,
                "pos": cfg.pos,
            })
        };
        let inject = FAB_JS.replace("__CFG__", &cfg_json.to_string());
        let probe = format!("(function(){{if(window.__jtFabNo==='{ver}')return 'no';return (window.__jtFabVer==='{ver}'&&window.__jtFabHost&&window.__jtFabHost.isConnected)?'ok':'#inject';}})()");
        // Make sure the launcher is in the tab.
        let ensure = |t: Tgt| {
            if t.js(&probe).is_ok_and(|out| out.trim() == "#inject") {
                let _ = t.js(&inject);
            }
        };
        if let Some(project) = request {
            // From the terminal: the launcher first, then pick.
            if t.js(&probe).is_ok() {
                ensure(t);
                inspect(t, &mut pending, project.as_deref(), &ensure);
            }
            continue;
        }
        // Excluded site: don't run any JavaScript in it (reading the URL is plain AppleScript).
        if !cfg.exclude.is_empty() && t.url().is_ok_and(|u| excluded(&u, &cfg.exclude)) {
            continue;
        }
        let drain = format!("(function(){{if(window.__jtFabNo==='{ver}')return '';if(window.__jtFabVer!=='{ver}'||!window.__jtFabHost||!window.__jtFabHost.isConnected)return '#inject';var o=window.__jtOut||[];window.__jtOut=[];return o.length?JSON.stringify(o):'';}})()");
        // Errors: no window, a page JavaScript can't run on (brave://, new tab), or Brave
        // blocking JavaScript from Apple Events. Nothing to do but try again later.
        let Ok(out) = t.js(&drain) else { continue };
        if out.trim() == "#inject" {
            let _ = t.js(&inject);
            continue;
        }
        let Ok(Value::Array(messages)) = serde_json::from_str::<Value>(out.trim()) else { continue };
        for m in messages {
            match m.get("t").and_then(|t| t.as_str()) {
                Some("pos") => {
                    let n = |k: &str| m.get(k).and_then(|v| v.as_i64());
                    if let (Some(r), Some(b)) = (n("r"), n("b")) {
                        cfg.corner = Some(Corner { r, b });
                        cfg.pos = None;
                        save_config(&cfg);
                    }
                }
                Some("model") => {
                    if let Some(model) = m.get("model").and_then(|v| v.as_str()).and_then(valid_model) {
                        cfg.model = model;
                        save_config(&cfg);
                    }
                }
                Some("exclude") => {
                    if let Some(d) = m.get("d").and_then(|v| v.as_str()).map(|d| d.trim().to_ascii_lowercase()).filter(|d| !d.is_empty()) {
                        if !cfg.exclude.contains(&d) {
                            cfg.exclude.push(d);
                            save_config(&cfg);
                        }
                        let _ = t.js(DESTROY_JS);
                    }
                }
                Some("inspect") => inspect(t, &mut pending, None, &ensure),
                Some("inspect-discard") => pending = None,
                Some("send") => {
                    let pick = if m.get("inspect").and_then(|v| v.as_bool()) == Some(true) { pending.take() } else { None };
                    if let Some(job) = make_job(&m, &cfg.model, pick) {
                        let _ = tx.unbounded_send(job);
                    }
                }
                _ => {}
            }
        }
    }
}

/// A project offered in the box, in the order of the sidebar. `icon` is a small data URI
/// (the page can't read local files), empty when the project has none.
#[derive(Clone, Debug)]
struct ProjectEntry {
    id: String,
    name: String,
    icon: String,
}

fn project_list() -> Vec<ProjectEntry> {
    workspace_state::StateStore::default_location()
        .load()
        .projects
        .into_iter()
        .map(|p| {
            let icon = p.icon_path().and_then(|path| icon_data_uri(&path)).unwrap_or_default();
            ProjectEntry { id: p.id, name: p.name, icon }
        })
        .collect()
}

/// `path` as a ≤48 px PNG (or the SVG itself) in a data URI; cached until the file changes.
fn icon_data_uri(path: &std::path::Path) -> Option<String> {
    use base64::Engine;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (std::time::SystemTime, Option<String>)>>> = OnceLock::new();
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, uri)) = cache.lock().ok()?.get(path)
        && *at == modified
    {
        return uri.clone();
    }
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let uri = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        std::fs::read(path).ok().filter(|b| b.len() < 200_000).map(|b| format!("data:image/svg+xml;base64,{}", b64(&b)))
    } else {
        let tmp = std::env::temp_dir().join(format!("fragua-fab-icon-{}.png", std::process::id()));
        let ok = crate::sys::command("sips").args(["-Z", "48", "-s", "format", "png"]).arg(path).arg("--out").arg(&tmp).output().is_ok_and(|o| o.status.success());
        let bytes = ok.then(|| std::fs::read(&tmp).ok()).flatten();
        let _ = std::fs::remove_file(&tmp);
        bytes.map(|b| format!("data:image/png;base64,{}", b64(&b)))
    };
    cache.lock().ok()?.insert(path.to_path_buf(), (modified, uri.clone()));
    uri
}

/// Changes when the projects, the rules or the script itself do (a change re-injects the
/// button, so pages already open pick up a new version of the app).
fn version(cfg: &Config, projects: &[ProjectEntry]) -> String {
    let text = format!("{:?}{:?}{FAB_JS}", cfg.rules, projects);
    let h = text.bytes().fold(5381u64, |h, b| h.wrapping_mul(33) ^ b as u64);
    format!("{h:x}")
}

fn make_job(m: &Value, default_model: &str, pick: Option<crate::brave::Pick>) -> Option<Job> {
    let s = |k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or_default().trim().to_string();
    let mut text = s("text");
    if text.is_empty() {
        if pick.is_none() {
            return None;
        }
        text = "Revisa este elemento de la página.".into();
    }
    let mut p = format!("{text}\n\n---\nEnviado desde Brave con el botón flotante de Fragua.\n");
    let (url, title, sel) = (s("url"), s("title"), s("sel"));
    if !url.is_empty() {
        p.push_str(&format!("- Página: {title} — {url}\n"));
    }
    if !sel.is_empty() {
        p.push_str(&format!("- Texto seleccionado en la página:\n```\n{sel}\n```\n"));
    }
    if let Some(pick) = &pick {
        p.push_str(&format!("\n{}\n", pick.summary));
        if let Some(shot) = &pick.shot {
            p.push_str(&format!("- Captura del elemento: {} (léela con Read)\n", shot.display()));
        }
    }
    p.push_str("Si necesitas ver la pestaña, usa brave_tabs, brave_eval_js o brave_screenshot.\n");

    let dir = workspace_state::state_dir().join("brave-ask");
    std::fs::create_dir_all(&dir).ok()?;
    // Keep only the latest few prompt files.
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut files: Vec<_> = rd.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
        files.sort();
        for (_, f) in files.iter().rev().skip(10) {
            let _ = std::fs::remove_file(f);
        }
    }
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let prompt_file = dir.join(format!("{ts}.md"));
    std::fs::write(&prompt_file, p).ok()?;
    let project = Some(s("project")).filter(|p| !p.is_empty());
    let model = valid_model(&s("model")).unwrap_or_else(|| default_model.to_string());
    Some(Job { project, prompt_file, model })
}

#[cfg(not(target_os = "macos"))]
fn brave_frontmost() -> bool {
    false
}

#[cfg(target_os = "macos")]
/// Is Brave the app in front? (The button only matters, and AppleScript only runs, then.)
#[allow(unexpected_cfgs)] // objc 0.2 macros
fn brave_frontmost() -> bool {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    objc::rc::autoreleasepool(|| unsafe {
        let ws: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
        if ws.is_null() {
            return false;
        }
        let app: *mut Object = msg_send![ws, frontmostApplication];
        if app.is_null() {
            return false;
        }
        let id: *mut Object = msg_send![app, bundleIdentifier];
        if id.is_null() {
            return false;
        }
        let c: *const std::os::raw::c_char = msg_send![id, UTF8String];
        !c.is_null() && std::ffi::CStr::from_ptr(c).to_string_lossy().starts_with("com.brave.Browser")
    })
}
