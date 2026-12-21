//! Plugin "TypeScript": the TypeScript 7 native compiler (`tsc --lsp --stdio`) as the language
//! server for TS/JS files (live errors, hover, go to definition). Fragua installs it with npm in
//! `<state>/tools/typescript`; the page shows the installed version, checks npm for a newer one
//! and updates with one button (restarting the open TypeScript servers). A project's own
//! TypeScript 7 (`node_modules`) wins over Fragua's.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{ClickEvent, Context, IntoElement, ParentElement, Render, SharedString, Styled, WeakEntity, Window, div, prelude::*, px};

use super::detail::{button, primary_button, section_title};
use super::{Manifest, builtin};
use crate::theme;
use crate::workspace::Workspace;

pub const ABOUT: &str = r#"## Qué hace
Errores de TypeScript y JavaScript mientras escribes, hover y «ir a la definición», con el compilador nativo de **TypeScript 7** (el de Go: mucho más rápido y con menos memoria que el de siempre).

- **Instala y actualiza**: Fragua lo instala con npm en su propia carpeta; tus repositorios no cambian. En Configuración ves la versión instalada y, cuando sale una nueva, el botón **Actualizar**.
- **Respeta tu proyecto**: si el repositorio ya tiene TypeScript 7 en `node_modules`, usa ese.
- **Apagado**: los archivos TS/JS se abren sin servidor de lenguaje (sin errores en vivo)."#;

pub fn manifest() -> Manifest {
    builtin(super::TYPESCRIPT, "TypeScript", "icons/ts.svg", "Errores en vivo en TS/JS con el compilador nativo de TypeScript 7; se actualiza con un botón.", vec![])
}

/// npm package of the native binary for this machine.
fn platform_package() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "typescript-darwin-arm64",
        ("macos", _) => "typescript-darwin-x64",
        ("windows", "aarch64") => "typescript-win32-arm64",
        ("windows", _) => "typescript-win32-x64",
        ("linux", "aarch64") => "typescript-linux-arm64",
        _ => "typescript-linux-x64",
    }
}

/// The native `tsc` of TypeScript ≥ 7 inside a `node_modules`, if there.
pub fn native_tsc(node_modules: &Path) -> Option<PathBuf> {
    let exe = if cfg!(windows) { "tsc.exe" } else { "tsc" };
    Some(node_modules.join("@typescript").join(platform_package()).join("lib").join(exe)).filter(|p| p.is_file())
}

pub fn install_dir() -> PathBuf {
    crate::language_servers::app_tools_dir().join("typescript")
}

/// Version Fragua installed (`None` = not installed).
pub fn installed_version() -> Option<String> {
    let text = std::fs::read_to_string(install_dir().join("node_modules/typescript/package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v["version"].as_str().map(String::from)
}

/// Latest TypeScript on npm. Blocking.
pub fn latest_version() -> anyhow::Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().into();
    let mut r = agent.get("https://registry.npmjs.org/typescript/latest").header("Accept", "application/json").call().map_err(|e| anyhow::anyhow!("npm: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&r.body_mut().read_to_string()?)?;
    v["version"].as_str().map(String::from).ok_or_else(|| anyhow::anyhow!("npm no devolvió la versión"))
}

/// `a` is a newer release than `b` (numeric `major.minor.patch`; pre-releases count as older).
pub fn is_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> (Vec<u64>, bool) {
        let (core, pre) = s.split_once('-').map(|(c, _)| (c, true)).unwrap_or((s, false));
        (core.split('.').map(|p| p.parse().unwrap_or(0)).collect(), pre)
    };
    let ((va, pa), (vb, pb)) = (parse(a), parse(b));
    va > vb || (va == vb && pb && !pa)
}

/// `npm install typescript@<version>` into Fragua's folder. Blocking. Returns the native `tsc`.
pub fn install(version: &str) -> anyhow::Result<PathBuf> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir)?;
    let npm = code_quality::which("npm").ok_or_else(|| anyhow::anyhow!("No encuentro npm (instala Node.js)"))?;
    let out = crate::sys::command(npm).arg("install").arg("--prefix").arg(&dir).args(["--no-audit", "--no-fund"]).arg(format!("typescript@{version}")).output()?;
    if !out.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    native_tsc(&dir.join("node_modules")).ok_or_else(|| anyhow::anyhow!("TypeScript {version} no trae el compilador nativo para esta máquina"))
}

/// The plugin's settings: installed version, latest on npm, install / update.
pub struct TypeScriptConfig {
    ws: WeakEntity<Workspace>,
    installed: Option<String>,
    latest: Option<Result<String, String>>,
    busy: Option<SharedString>,
    message: Option<(String, bool)>,
}

impl TypeScriptConfig {
    pub fn new(ws: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let mut this = Self { ws, installed: installed_version(), latest: None, busy: None, message: None };
        this.check(cx);
        this
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        self.latest = None;
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async { latest_version().map_err(|e| e.to_string()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.latest = Some(r);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn install(&mut self, version: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(format!("Instalando TypeScript {version}…").into());
        self.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let v = version.clone();
            let r = cx.background_executor().spawn(async move { install(&v) }).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                this.installed = installed_version();
                this.message = Some(match r {
                    Ok(_) => {
                        // Open TS files reconnect to the new compiler.
                        if let Some(ws) = this.ws.upgrade() {
                            ws.update(cx, |w, cx| w.restart_typescript_servers(cx));
                        }
                        (format!("TypeScript {version} instalado. Los archivos TS/JS abiertos ya lo usan."), false)
                    }
                    Err(e) => (format!("{e:#}"), true),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for TypeScriptConfig {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = |t: String| div().flex_1().text_size(px(13.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(t);
        let installed = self.installed.clone();
        let mut row = div().flex().items_center().gap(px(8.)).child(text(match &installed {
            Some(v) => format!("Instalado: TypeScript {v}"),
            None => "No instalado".into(),
        }));
        match &self.latest {
            None => row = row.child(div().text_size(px(12.)).text_color(theme::rgb(theme::TEXT_FAINT)).child("Buscando versión nueva…")),
            Some(Err(e)) => row = row.child(div().text_size(px(12.)).text_color(theme::rgb(theme::TEXT_FAINT)).child(format!("No se pudo revisar npm: {e}"))),
            Some(Ok(latest)) => {
                let newer = installed.as_deref().is_none_or(|i| is_newer(latest, i));
                if newer && self.busy.is_none() {
                    let v = latest.clone();
                    let label = if installed.is_some() { format!("Actualizar a {latest}") } else { format!("Instalar {latest}") };
                    row = row.child(primary_button("ts-update", label).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.install(v.clone(), cx))));
                } else if !newer {
                    row = row.child(div().text_size(px(12.)).text_color(theme::rgb(theme::ADDED)).child("Al día"));
                }
            }
        }
        if self.busy.is_none() {
            row = row.child(button("ts-check", "icons/fetch.svg", "Revisar").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.check(cx))));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(section_title("Versión"))
            .child(row)
            .when_some(self.busy.clone(), |d, b| d.child(div().text_size(px(12.)).text_color(theme::rgb(theme::ACCENT)).child(b)))
            .when_some(self.message.clone(), |d, (m, err)| d.child(div().text_size(px(12.)).text_color(theme::rgb(if err { theme::DELETED } else { theme::ADDED })).child(m)))
            .child(div().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(format!("Carpeta: {}", install_dir().display())))
    }
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn versions() {
        assert!(is_newer("7.1.2", "7.0.0-dev.20260707.2"));
        assert!(is_newer("7.10.0", "7.9.9"));
        assert!(is_newer("7.1.0", "7.1.0-rc"));
        assert!(!is_newer("7.1.2", "7.1.2"));
        assert!(!is_newer("7.1.1-rc", "7.1.2"));
    }
}
