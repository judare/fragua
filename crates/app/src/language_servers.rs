//! Language servers per project: TypeScript Go (`tsgo --lsp --stdio`), Intelephense for PHP
//! (`intelephense --stdio`) and `oxlint --lsp`.
//! Started lazily when the first relevant file is opened; all are stopped (processes killed)
//! when the project is switched, because the map and the editors holding them are dropped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{Context, Entity, WeakEntity};
use lsp_client::LspServer;

use crate::editor_view::EditorView;
use crate::workspace::Workspace;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServerKind {
    TypeScript,
    Php,
    Oxlint,
}

impl ServerKind {
    pub fn name(self) -> &'static str {
        match self {
            ServerKind::TypeScript => "tsgo",
            ServerKind::Php => PHP_SERVER,
            ServerKind::Oxlint => "oxlint",
        }
    }
}

/// Name the PHP language server is registered under (diagnostic codes become `php(P1009)`).
pub const PHP_SERVER: &str = "intelephense";

enum Slot {
    Starting(Vec<WeakEntity<EditorView>>),
    Ready(Arc<LspServer>),
    Failed,
}

#[derive(Default)]
pub struct LanguageServers {
    slots: HashMap<(ServerKind, PathBuf), Slot>,
}

impl LanguageServers {
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// Stop the servers of one kind; open files start them again (e.g. after an update).
    pub fn stop(&mut self, kind: ServerKind) {
        self.slots.retain(|(k, _), _| *k != kind);
    }

    pub fn running(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s, Slot::Ready(_)))
            .map(|((kind, root), _)| {
                let name = kind.name();
                format!("{name} · {}", root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            })
            .collect();
        v.sort();
        v
    }
}

pub fn app_tools_dir() -> PathBuf {
    workspace_state::state_dir().join("tools")
}

/// TypeScript language server (plugin "TypeScript"): the project's own TypeScript 7 native
/// `tsc` first (root, then repo), a project-local `tsgo` (native preview), then Fragua's
/// install, then a `tsgo` on PATH. Native binaries over npm's `node` wrappers (one process
/// less, ~40 MB less RAM). `None` with the plugin off.
pub fn locate_tsgo(root: &Path, repo: &Path) -> Option<PathBuf> {
    if !crate::plugins::enabled(crate::plugins::TYPESCRIPT) {
        return None;
    }
    use crate::plugins::typescript::native_tsc;
    let preview = |nm: &Path| [nm.join("@typescript/native-preview-darwin-arm64/lib/tsgo"), nm.join(".bin/tsgo")].into_iter().find(|p| p.is_file());
    let project = [root.join("node_modules"), repo.join("node_modules")];
    project
        .iter()
        .find_map(|nm| native_tsc(nm).or_else(|| preview(nm)))
        .or_else(|| native_tsc(&crate::plugins::typescript::install_dir().join("node_modules")))
        .or_else(|| preview(&app_tools_dir().join("tsgo/node_modules")))
        .or_else(|| code_quality::which("tsgo"))
}

/// Install the latest TypeScript (the plugin's install). Blocking.
pub fn install_tsgo() -> anyhow::Result<PathBuf> {
    let latest = crate::plugins::typescript::latest_version()?;
    crate::plugins::typescript::install(&latest)
}

/// Intelephense: project-local (`node_modules/.bin`), then the app-managed install, then PATH.
/// It's a Node script; Node comes from the login-shell PATH the app imports at startup.
pub fn locate_intelephense(root: &Path, repo: &Path) -> Option<PathBuf> {
    [root.join("node_modules"), repo.join("node_modules"), app_tools_dir().join("intelephense/node_modules")]
        .into_iter()
        .map(|nm| nm.join(".bin/intelephense"))
        .find(|p| p.is_file())
        .or_else(|| code_quality::which("intelephense"))
}

pub fn install_intelephense() -> anyhow::Result<PathBuf> {
    let dir = app_tools_dir().join("intelephense");
    std::fs::create_dir_all(&dir)?;
    let npm = code_quality::which("npm").ok_or_else(|| anyhow::anyhow!("npm not found on PATH (Intelephense needs Node.js)"))?;
    let out = std::process::Command::new(npm)
        .arg("install")
        .arg("--prefix")
        .arg(&dir)
        .args(["--no-audit", "--no-fund", "intelephense"])
        .output()?;
    if !out.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let bin = dir.join("node_modules/.bin/intelephense");
    anyhow::ensure!(bin.is_file(), "intelephense was not installed");
    Ok(bin)
}

/// Settings Intelephense asks for (`workspace/configuration`, section "intelephense").
/// Everything else keeps its defaults; telemetry is off.
pub fn intelephense_settings() -> serde_json::Value {
    serde_json::json!({ "intelephense": { "telemetry": { "enabled": false } } })
}

pub fn is_php(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "php" | "phtml"))
}

/// PHP project root for a file: nearest folder with composer.json, within the repo; otherwise
/// the repo itself (plain PHP sites without Composer still get a workspace index).
pub fn php_root(file: &Path, repo: &Path) -> PathBuf {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d.join("composer.json").is_file() {
            return d.to_path_buf();
        }
        if d == repo {
            break;
        }
        dir = d.parent();
    }
    repo.to_path_buf()
}

/// TypeScript project root for a file: nearest folder with tsconfig/jsconfig, within the repo.
pub fn ts_root(file: &Path, repo: &Path) -> Option<PathBuf> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d.join("tsconfig.json").is_file() || d.join("jsconfig.json").is_file() {
            return Some(d.to_path_buf());
        }
        if d == repo {
            break;
        }
        dir = d.parent();
    }
    let pkg = std::fs::read_to_string(repo.join("package.json")).unwrap_or_default();
    pkg.contains("\"typescript\"").then(|| repo.to_path_buf())
}

pub fn ts_language_id(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        _ => return None,
    })
}

pub fn language_id(path: &Path) -> &'static str {
    ts_language_id(path).unwrap_or_else(|| {
        if is_php(path) {
            "php"
        } else if path.extension().is_some_and(|e| e == "vue") {
            "vue"
        } else {
            "plaintext"
        }
    })
}

impl Workspace {
    pub(crate) fn sync_server_status(&mut self, cx: &mut Context<Self>) {
        let running = self.lsp.running();
        if let Some(tp) = self.tools_panel_entity() {
            tp.update(cx, |t, cx| t.set_servers(running, cx));
        }
    }

    /// Attach (starting if needed) a language server to an editor.
    pub(crate) fn ensure_server(&mut self, kind: ServerKind, root: PathBuf, program: PathBuf, args: Vec<&'static str>, view: &Entity<EditorView>, cx: &mut Context<Self>) {
        let key = (kind, root.clone());
        match self.lsp.slots.get_mut(&key) {
            Some(Slot::Ready(server)) => {
                let server = server.clone();
                view.update(cx, |v, cx| v.attach_lsp(server, cx));
                return;
            }
            Some(Slot::Starting(waiters)) => {
                waiters.push(view.downgrade());
                return;
            }
            Some(Slot::Failed) => return,
            None => {}
        }
        self.lsp.slots.insert(key.clone(), Slot::Starting(vec![view.downgrade()]));
        let name = kind.name();
        let settings = if kind == ServerKind::Php { intelephense_settings() } else { serde_json::Value::Null };
        cx.spawn(async move |this, cx| {
            let r = root.clone();
            let result = cx.background_executor().spawn(async move { LspServer::start_with_settings(name, &program, &args, &r, settings) }).await;
            let _ = this.update(cx, |this, cx| {
                let waiters = match this.lsp.slots.remove(&key) {
                    Some(Slot::Starting(w)) => w,
                    // Project switched while starting: drop the server.
                    _ => return,
                };
                match result {
                    Ok(server) => {
                        for w in waiters {
                            if let Some(v) = w.upgrade() {
                                let s = server.clone();
                                v.update(cx, |v, cx| v.attach_lsp(s, cx));
                            }
                        }
                        this.lsp.slots.insert(key, Slot::Ready(server));
                        this.sync_server_status(cx);
                    }
                    Err(e) => {
                        this.error = Some(format!("{name} language server failed: {e:#}").into());
                        this.lsp.slots.insert(key, Slot::Failed);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Restart the TypeScript servers (new compiler installed): stop them, then reattach every
    /// open editor.
    pub(crate) fn restart_typescript_servers(&mut self, cx: &mut Context<Self>) {
        self.lsp.stop(ServerKind::TypeScript);
        self.sync_server_status(cx);
        let views: Vec<Entity<EditorView>> = self.editors.values().flat_map(|t| t.tabs.iter().cloned()).collect();
        for view in views {
            self.attach_file_tools(&view, cx);
        }
    }

    /// Decide which servers a freshly opened file needs.
    pub(crate) fn attach_language_servers(&mut self, view: &Entity<EditorView>, repo: &Path, tools: &crate::editor_view::FileTools, cx: &mut Context<Self>) {
        let Some(path) = view.read(cx).path().cloned() else { return };
        if ts_language_id(&path).is_some() {
            if let Some(root) = ts_root(&path, repo) {
                if let Some(tsgo) = locate_tsgo(&root, repo) {
                    self.ensure_server(ServerKind::TypeScript, root, tsgo, vec!["--lsp", "--stdio"], view, cx);
                }
            }
        }
        if is_php(&path) {
            let root = php_root(&path, repo);
            if let Some(bin) = locate_intelephense(&root, repo) {
                self.ensure_server(ServerKind::Php, root, bin, vec!["--stdio"], view, cx);
            }
        }
        if code_quality::lintable(&path) {
            if let Some(ox) = &tools.oxlint {
                self.ensure_server(ServerKind::Oxlint, ox.cwd.clone(), ox.bin.clone(), vec!["--lsp"], view, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn php_files_and_roots() {
        assert!(is_php(Path::new("app/Models/User.php")));
        assert!(is_php(Path::new("views/home.PHTML")));
        assert!(!is_php(Path::new("index.ts")));
        assert_eq!(language_id(Path::new("a.php")), "php");
        assert_eq!(language_id(Path::new("a.ts")), "typescript");

        let repo = std::env::temp_dir().join(format!("fragua-php-root-{}", std::process::id()));
        let api = repo.join("services/api");
        std::fs::create_dir_all(api.join("app/Http")).unwrap();
        std::fs::write(api.join("composer.json"), "{}").unwrap();
        assert_eq!(php_root(&api.join("app/Http/Kernel.php"), &repo), api);
        std::fs::create_dir_all(repo.join("legacy")).unwrap();
        assert_eq!(php_root(&repo.join("legacy/index.php"), &repo), repo);
        std::fs::remove_dir_all(&repo).unwrap();
    }
}
