//! MCP servers reached through Fragua instead of directly by Claude. A server "routed" here is
//! hidden from Claude sessions started in Fragua (`permissions.deny` on its own name) and
//! registered instead as `fragua_<alias>`: a stdio child (`juan-terminal --mcp-proxy <alias>`)
//! that connects to the real server and relays every message. Tools show up as
//! `mcp__fragua_<alias>__<tool>`.
//!
//! Routing is global (a routed server is hidden from every Fragua session), but connections are
//! per project: each project turns the server on for itself and, for HTTP servers, signs in
//! with its own account — project A with one account, B with another, C without the server.
//!
//! HTTP servers sign in with Fragua's own OAuth (MCP authorization: discovery, dynamic client
//! registration, PKCE, loopback redirect), not with Claude's or claude.ai's login; stdio servers
//! run as the proxy's child. Routes live in `<state>/mcp-proxy.json`; tokens, encrypted, in
//! `<state>/mcp-proxy/<project>--<alias>.tok` (the key in the Keychain).

pub mod oauth;
pub mod serve;
pub mod upstream;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How Fragua reaches the real server.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum Target {
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
}

/// A server routed through Fragua.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Route {
    /// The server's name as Claude knows it (`claude.ai Axiom`, `blokay`).
    pub name: String,
    /// Short name: the proxy registers as `fragua_<alias>`.
    pub alias: String,
    #[serde(flatten)]
    pub target: Target,
    /// Projects (ids) where it's on. Elsewhere the session doesn't get it.
    #[serde(default)]
    pub projects: BTreeSet<String>,
}

impl Route {
    /// Key of the proxy in the session's `--mcp-config`.
    pub fn server_key(&self) -> String {
        format!("fragua_{}", self.alias)
    }
}

/// `claude.ai Axiom` → `axiom`, `my server.v2` → `my_server_v2`.
pub fn alias_for(name: &str) -> String {
    let base = name.strip_prefix("claude.ai ").unwrap_or(name).to_lowercase();
    let s: String = base.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let s = s.split('_').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_");
    if s.is_empty() { "server".into() } else { s }
}

fn config_file() -> PathBuf {
    workspace_state::state_dir().join("mcp-proxy.json")
}

pub fn tokens_dir() -> PathBuf {
    workspace_state::state_dir().join("mcp-proxy")
}

/// Where a project's sign-in to a server is kept (a file stem): one account per project.
pub fn account(project_id: &str, alias: &str) -> String {
    let safe: String = project_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{safe}--{alias}")
}

pub fn routes() -> Vec<Route> {
    std::fs::read_to_string(config_file())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| serde_json::from_value::<Vec<Route>>(v.get("routes")?.clone()).ok())
        .unwrap_or_default()
}

fn save(routes: &[Route]) -> std::io::Result<()> {
    let p = config_file();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, serde_json::to_string_pretty(&json!({"routes": routes})).unwrap_or_default())
}

pub fn route_by_alias(alias: &str) -> Option<Route> {
    routes().into_iter().find(|r| r.alias == alias)
}

/// Route a server through Fragua (or back to direct with `None`). Applies to Claude sessions
/// started afterwards.
pub fn set_route(name: &str, target: Option<Target>) -> std::io::Result<Option<Route>> {
    let mut all = routes();
    let old = all.iter().position(|r| r.name == name).map(|i| all.remove(i));
    let new = target.map(|target| {
        // Keep the alias it had; else a free one.
        let alias = old.as_ref().map(|r| r.alias.clone()).unwrap_or_else(|| {
            let base = alias_for(name);
            let mut a = base.clone();
            let mut n = 2;
            while all.iter().any(|r| r.alias == a) {
                a = format!("{base}_{n}");
                n += 1;
            }
            a
        });
        let projects = old.as_ref().map(|r| r.projects.clone()).unwrap_or_default();
        Route { name: name.to_string(), alias, target, projects }
    });
    if let Some(r) = &new {
        all.push(r.clone());
    }
    save(&all)?;
    if new.is_none()
        && let Some(r) = &old
    {
        for p in &r.projects {
            oauth::forget(&account(p, &r.alias));
        }
    }
    crate::claude_tools::refresh_settings();
    crate::refresh_all_mcp_configs();
    Ok(new)
}

/// Turn a routed server on or off in one project. Off also signs that project out.
pub fn set_in_project(name: &str, project_id: &str, on: bool) -> std::io::Result<()> {
    let mut all = routes();
    let Some(r) = all.iter_mut().find(|r| r.name == name) else { return Ok(()) };
    if on {
        r.projects.insert(project_id.to_string());
    } else {
        r.projects.remove(project_id);
        oauth::forget(&account(project_id, &r.alias));
    }
    save(&all)?;
    crate::refresh_all_mcp_configs();
    Ok(())
}

/// What to route for a server: its URL (HTTP) or, from the config files, its command (stdio).
/// `None` for what Fragua can't reach (legacy SSE, plugin servers it can't see the command of).
pub fn target_for(server: &crate::claude_tools::McpServer) -> Option<Target> {
    if let Some(def) = crate::claude_tools::server_definition(server) {
        if let Some(url) = def.get("url").and_then(Value::as_str) {
            if def.get("type").and_then(Value::as_str) == Some("sse") {
                return None;
            }
            let headers = def.get("headers").and_then(Value::as_object).map(|h| h.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
            return Some(Target::Http { url: url.to_string(), headers });
        }
        let command = def.get("command").and_then(Value::as_str)?.to_string();
        let args = def.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        let env = def.get("env").and_then(Value::as_object).map(|h| h.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
        let cwd = def.get("cwd").and_then(Value::as_str).map(String::from).or_else(|| server.repo.as_ref().map(|r| r.display().to_string()));
        return Some(Target::Stdio { command, args, env, cwd });
    }
    let t = server.target.trim();
    (t.starts_with("https://") || t.starts_with("http://")).then(|| Target::Http { url: t.to_string(), headers: BTreeMap::new() })
}

/// The proxies for a project's Claude sessions: one stdio entry per routed server that is
/// switched on globally and on in this project.
pub fn session_entries(exe: &str, project_id: &str) -> Vec<(String, Value)> {
    let off = crate::claude_tools::disabled();
    routes()
        .into_iter()
        .filter(|r| !off.contains(&format!("mcp:{}", r.name)) && r.projects.contains(project_id))
        .map(|r| (r.server_key(), json!({"type": "stdio", "command": exe, "args": ["--mcp-proxy", r.alias, project_id]})))
        .collect()
}

/// State of a routed server, as the panel shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum Health {
    Ok,
    NeedsLogin,
    Error(String),
}

/// Probe a routed server for a project (blocking): initialize with that project's token.
pub fn probe(route: &Route, project_id: &str) -> Health {
    match &route.target {
        Target::Stdio { .. } => Health::Ok,
        Target::Http { url, headers } => match upstream::Http::new(&account(project_id, &route.alias), url, headers).initialize(&serve::init_params()) {
            Ok(_) => Health::Ok,
            Err(e) if upstream::is_auth(&e) => Health::NeedsLogin,
            Err(e) => Health::Error(e.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::alias_for;

    #[test]
    fn aliases() {
        assert_eq!(alias_for("claude.ai Axiom"), "axiom");
        assert_eq!(alias_for("claude.ai Google Calendar"), "google_calendar");
        assert_eq!(alias_for("monday.com"), "monday_com");
        assert_eq!(alias_for("blokay"), "blokay");
        assert_eq!(alias_for("--"), "server");
    }
}
