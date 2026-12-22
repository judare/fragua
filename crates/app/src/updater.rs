//! Checks at launch whether the official repo (github.com/judare/fragua) has a newer Fragua and,
//! when it does, shows a sidebar card; "Actualizar" runs `packaging/update.sh` (embedded here)
//! detached, which replaces the app and opens it again.
//!
//! Two kinds of install, told apart at build time (see build.rs):
//! - Release (the DMG built by CI): compares its version with the latest GitHub release and
//!   installs that release's DMG.
//! - Source (built from a clone with build-app.sh): compares the commit it was built from with
//!   `main` on GitHub, then pulls (fast-forward only) and rebuilds in that clone.
//!
//! Debug builds (`cargo run`) never check.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use gpui::{App, FontWeight, div, prelude::*, px};

use crate::theme;

const REPO: &str = "judare/fragua";
const REPO_URL: &str = "https://github.com/judare/fragua.git";
const SCRIPT: &str = include_str!("../../../packaging/update.sh");

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Source(PathBuf),
    Release { app: PathBuf, dmg_url: String },
}

#[derive(Clone, Debug, PartialEq)]
enum Status {
    UpToDate,
    Available { target: Target, latest: String, detail: String },
    Updating { source: bool },
    Failed(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::UpToDate);
static CHANGED: OnceLock<futures::channel::mpsc::UnboundedSender<()>> = OnceLock::new();

fn status() -> Status {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_status(s: Status) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = s;
    if let Some(tx) = CHANGED.get() {
        let _ = tx.unbounded_send(());
    }
}

/// Start the check (in the background, a few seconds after launch so it never competes with
/// startup) and repaint the windows when its result arrives.
pub fn init(cx: &mut App) {
    // In-app updates replace a macOS app bundle; on Windows the new installer is run by hand.
    if cfg!(debug_assertions) || !cfg!(target_os = "macos") {
        return;
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    let _ = CHANGED.set(tx);
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while rx.next().await.is_some() {
            if cx.update(|cx| cx.refresh_windows()).is_err() {
                break;
            }
        }
    })
    .detach();
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(5));
            match check() {
                Ok(Some(s)) => set_status(s),
                Ok(None) => {}
                Err(e) => eprintln!("update check: {e}"),
            }
        })
        .ok();
}

fn check() -> anyhow::Result<Option<Status>> {
    if env!("FRAGUA_RELEASE") == "1" {
        let Some(app) = bundle_path() else { return Ok(None) };
        let current = env!("FRAGUA_VERSION");
        let (tag, dmg_url) = latest_release()?;
        if parse_version(&tag) > parse_version(current) {
            return Ok(Some(Status::Available { target: Target::Release { app, dmg_url }, latest: tag.clone(), detail: format!("v{} → {tag}", current.trim_start_matches('v')) }));
        }
        return Ok(None);
    }
    let dir = PathBuf::from(env!("FRAGUA_SOURCE_DIR"));
    let built = env!("FRAGUA_GIT_SHA");
    if built.is_empty() || !dir.join(".git").exists() {
        return Ok(None);
    }
    git(&dir, &["fetch", "--quiet", REPO_URL, "main"])?;
    // Up to date when main is already contained in the commit this build came from (also
    // when the clone has local commits on top of it).
    let ancestor = crate::sys::command("git").arg("-C").arg(&dir).args(["merge-base", "--is-ancestor", "FETCH_HEAD", built]).stdin(Stdio::null()).status()?;
    match ancestor.code() {
        Some(0) => return Ok(None),
        Some(1) => {}
        _ => anyhow::bail!("merge-base failed (unknown build commit {built}?)"),
    }
    let latest = git(&dir, &["rev-parse", "--short", "FETCH_HEAD"])?;
    let count: usize = git(&dir, &["rev-list", "--count", &format!("{built}..FETCH_HEAD")])?.parse().unwrap_or(0);
    let detail = match count {
        0 => format!("main en {latest}"),
        1 => format!("1 cambio nuevo en main ({latest})"),
        n => format!("{n} cambios nuevos en main ({latest})"),
    };
    Ok(Some(Status::Available { target: Target::Source(dir), latest, detail }))
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = crate::sys::command("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).output()?;
    anyhow::ensure!(out.status.success(), "git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Tag of the latest release and the URL of its Apple Silicon DMG.
fn latest_release() -> anyhow::Result<(String, String)> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().into();
    let mut resp = agent.get(&format!("https://api.github.com/repos/{REPO}/releases/latest")).header("User-Agent", "fragua-updater").header("Accept", "application/vnd.github+json").call()?;
    let mut body = String::new();
    resp.body_mut().as_reader().read_to_string(&mut body)?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    let tag = v["tag_name"].as_str().ok_or_else(|| anyhow::anyhow!("release without tag_name"))?.to_string();
    let dmg = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["browser_download_url"].as_str())
        .find(|u| u.ends_with("-arm64.dmg"))
        .ok_or_else(|| anyhow::anyhow!("release {tag} has no arm64 DMG"))?
        .to_string();
    Ok((tag, dmg))
}

fn parse_version(v: &str) -> (u64, u64, u64) {
    let mut it = v.trim().trim_start_matches('v').split(['.', '-']).map(|p| p.parse::<u64>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// `…/Fragua.app` when running from an app bundle.
fn bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

fn log_path() -> PathBuf {
    workspace_state::state_dir().join("update.log")
}

fn dismissed_path() -> PathBuf {
    workspace_state::state_dir().join("update-dismissed")
}

fn is_dismissed(latest: &str) -> bool {
    std::fs::read_to_string(dismissed_path()).is_ok_and(|s| s.trim() == latest)
}

/// Run update.sh detached (its own process group, so it outlives the app it quits). If it
/// fails before replacing the app, the card shows the last line of the log.
fn start(target: Target) {
    let run = || -> anyhow::Result<std::process::Child> {
        let dir = workspace_state::state_dir();
        std::fs::create_dir_all(&dir)?;
        let script = dir.join("update.sh");
        std::fs::write(&script, SCRIPT)?;
        let log = std::fs::OpenOptions::new().create(true).append(true).open(log_path())?;
        let mut cmd = crate::sys::command("/bin/zsh");
        cmd.arg(&script);
        match &target {
            Target::Source(d) => cmd.arg("source").arg(d),
            Target::Release { app, dmg_url } => cmd.arg("release").arg(app).arg(dmg_url),
        };
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        Ok(cmd.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log).spawn()?)
    };
    match run() {
        Ok(mut child) => {
            set_status(Status::Updating { source: matches!(target, Target::Source(_)) });
            std::thread::spawn(move || {
                if let Ok(s) = child.wait()
                    && !s.success()
                {
                    let last = std::fs::read_to_string(log_path()).ok().and_then(|l| l.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string)).unwrap_or_default();
                    set_status(Status::Failed(last));
                }
            });
        }
        Err(e) => set_status(Status::Failed(e.to_string())),
    }
}

/// Sidebar card: update available (Actualizar / ✕), in progress, or failed (Ver log / ✕).
pub fn sidebar_card(_cx: &App) -> Option<gpui::AnyElement> {
    let (title, detail, button, accent): (&str, String, Option<(&str, Box<dyn Fn() + 'static>)>, bool) = match status() {
        Status::UpToDate => return None,
        Status::Available { target, latest, detail } => {
            if is_dismissed(&latest) {
                return None;
            }
            ("Actualización disponible", detail, Some(("Actualizar", Box::new(move || start(target.clone())))), true)
        }
        Status::Updating { source } => ("Actualizando Fragua…", if source { "Compilando; se reabre al terminar".into() } else { "Descargando; se reabre al terminar".into() }, None, true),
        Status::Failed(msg) => (
            "La actualización falló",
            msg,
            Some((
                "Ver log",
                Box::new(|| {
                    crate::sys::detach(crate::sys::command("open").arg("-e").arg(log_path()));
                }),
            )),
            false,
        ),
    };
    let dismiss_key = match status() {
        Status::Available { latest, .. } => Some(latest),
        _ => None,
    };
    let closable = !matches!(status(), Status::Updating { .. });
    Some(
        div()
            .id("update-card")
            .flex()
            .items_center()
            .gap(px(10.))
            .mx(px(8.))
            .mb(px(8.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(12.))
            .bg(theme::rgb(theme::HOVER))
            .border_1()
            .border_color(theme::rgb(theme::BORDER))
            .child(div().w(px(3.)).h(px(30.)).flex_none().rounded(px(2.)).bg(theme::rgb(if accent { theme::ACCENT } else { theme::TEXT_FAINT })))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT)).child(title))
                    .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_FAINT)).child(detail)),
            )
            .when_some(button, |d, (label, action)| {
                d.child(crate::plugins::detail::primary_button("update-card-action", label).h(px(24.)).px(px(10.)).on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    action();
                    window.refresh();
                }))
            })
            .when(closable, |d| {
                d.child(
                    div()
                        .id("update-card-close")
                        .flex_none()
                        .p(px(4.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::rgb(theme::BORDER)))
                        .tooltip(|_, cx| cx.new(|_| crate::git_panel::Tooltip("Omitir esta versión")).into())
                        .child(gpui::svg().path("icons/close.svg").size(px(10.)).text_color(theme::rgb(theme::TEXT_FAINT)))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            match &dismiss_key {
                                Some(latest) => {
                                    let _ = std::fs::write(dismissed_path(), latest);
                                }
                                None => set_status(Status::UpToDate),
                            }
                            window.refresh();
                        }),
                )
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::parse_version;

    #[test]
    fn versions_compare() {
        assert!(parse_version("v0.2.10") > parse_version("0.2.3"));
        assert!(parse_version("v0.3.0") > parse_version("v0.2.9"));
        assert!(parse_version("v0.2.3") == parse_version("0.2.3"));
    }
}
