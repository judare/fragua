//! What Claude Code gets inside Fragua, grouped (Brave, WhatsApp, SSH, Moli, other MCP
//! servers, skills), and switching groups off so their tools — and their context — are gone
//! from new Claude sessions:
//! - our own MCP tools: the `--mcp-servers` server stops listing them (and their instructions);
//! - other MCP servers: `permissions.deny: ["mcp__<server>"]` in the settings the `claude`
//!   wrapper passes (only sessions started in Fragua);
//! - skills: their folder moves out of `~/.claude/skills` (global, reversible).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Tools of Fragua's own MCP server.
    Builtin,
    /// Another MCP server configured for Claude.
    Mcp,
    /// Skill folder(s) in `~/.claude/skills`.
    Skill,
}

#[derive(Clone)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub kind: Kind,
    /// Tool names (builtin), the server name (MCP) or skill folder names.
    pub items: Vec<String>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn state_file() -> PathBuf {
    workspace_state::state_dir().join("claude-tools.json")
}

pub fn skills_dir() -> PathBuf {
    home().join(".claude/skills")
}

/// Where switched-off skills wait.
pub fn disabled_skills_dir() -> PathBuf {
    workspace_state::state_dir().join("skills-disabled")
}

pub fn disabled() -> BTreeSet<String> {
    std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("disabled").and_then(|d| d.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default()
}

fn save(set: &BTreeSet<String>) -> std::io::Result<()> {
    let p = state_file();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, json!({"disabled": set}).to_string())
}

fn names(tools: Vec<Value>) -> Vec<String> {
    tools.iter().filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(String::from)).collect()
}

/// Group of the web tools in use: Fragua's browser when its plugin is on, else Brave.
pub fn web_group_id() -> &'static str {
    if crate::plugins::browser::enabled() { "browser" } else { "brave" }
}

fn builtin_groups() -> Vec<Group> {
    let g = |id: &str, name: &str, desc: &str, items: Vec<String>| Group { id: id.into(), name: name.into(), desc: desc.into(), kind: Kind::Builtin, items };
    vec![
        if crate::plugins::browser::enabled() {
            g("browser", "Navegador de Fragua", "Fragua's browser (plugin): tabs, open, screenshot, run JS, pick an element", names(crate::plugins::browser::mcp::tools()))
        } else {
            g("brave", "Brave", "Your browser with your logins: tabs, open, screenshot, run JS", names(crate::brave::tools()))
        },
        g("whatsapp", "WhatsApp", "List, read and search chats, media, send (with approval)", names(crate::wa_mcp::tools())),
        g("ssh", "SSH servers", "The project's servers: list them and run commands", vec!["list_servers".into(), "ssh_exec".into()]),
        g("dev-servers", "Dev servers", "Local ports of the project, so Claude uses localhost", vec!["list_dev_servers".into()]),
    ]
}

/// Tool names of our MCP server that are switched off (read by `--mcp-servers`).
pub fn hidden_builtin_tools() -> Vec<String> {
    let off = disabled();
    // Plugins switched off hide their tools too (WhatsApp, SSH servers).
    let plugin_off = |id: &str| match id {
        "whatsapp" => !crate::plugins::enabled(crate::plugins::WHATSAPP),
        "ssh" => !crate::plugins::enabled(crate::plugins::SSH),
        _ => false,
    };
    builtin_groups().into_iter().filter(|g| off.contains(&g.id) || plugin_off(&g.id)).flat_map(|g| g.items).collect()
}

fn skill_dirs(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("SKILL.md").is_file())
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .collect();
    v.sort();
    v
}

fn skill_desc(name: &str) -> String {
    let md = [skills_dir(), disabled_skills_dir()].iter().find_map(|d| std::fs::read_to_string(d.join(name).join("SKILL.md")).ok()).unwrap_or_default();
    md.lines()
        .find_map(|l| l.strip_prefix("description:"))
        .map(|d| d.trim().trim_matches('"').to_string())
        .map(|d| if d.chars().count() > 110 { format!("{}…", d.chars().take(110).collect::<String>()) } else { d })
        .unwrap_or_default()
}

fn skill_groups() -> Vec<Group> {
    let mut all: BTreeSet<String> = skill_dirs(&skills_dir()).into_iter().collect();
    all.extend(skill_dirs(&disabled_skills_dir()));
    let moli: Vec<String> = all.iter().filter(|s| crate::moli::SKILLS.contains(&s.as_str())).cloned().collect();
    let mut out = Vec::new();
    if !moli.is_empty() {
        out.push(Group { id: "skill:moli".into(), name: "Moli".into(), desc: "Headless browser: fetch pages, web search, CDP server".into(), kind: Kind::Skill, items: moli });
    }
    for s in all.iter().filter(|s| !crate::moli::SKILLS.contains(&s.as_str())) {
        out.push(Group { id: format!("skill:{s}"), name: s.clone(), desc: skill_desc(s), kind: Kind::Skill, items: vec![s.clone()] });
    }
    out
}

/// MCP servers from `~/.claude.json` (user scope and the projects' repos) and the repos' `.mcp.json`.
fn mcp_groups(repos: &[PathBuf]) -> Vec<Group> {
    let mut found: BTreeSet<String> = BTreeSet::new();
    let keys = |v: Option<&Value>| -> Vec<String> { v.and_then(|m| m.as_object()).map(|o| o.keys().cloned().collect()).unwrap_or_default() };
    if let Some(cfg) = std::fs::read_to_string(home().join(".claude.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        found.extend(keys(cfg.get("mcpServers")));
        for r in repos {
            found.extend(keys(cfg.get("projects").and_then(|p| p.get(r.to_string_lossy().as_ref())).and_then(|p| p.get("mcpServers"))));
        }
    }
    for r in repos {
        if let Some(v) = std::fs::read_to_string(r.join(".mcp.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            found.extend(keys(v.get("mcpServers")));
        }
    }
    found.remove("juan-terminal");
    found.into_iter().map(|s| Group { id: format!("mcp:{s}"), name: s.clone(), desc: "MCP server".into(), kind: Kind::Mcp, items: vec![s] }).collect()
}

pub fn groups(repos: &[PathBuf]) -> Vec<Group> {
    let mut v = builtin_groups();
    v.extend(mcp_groups(repos));
    v.extend(skill_groups());
    v
}

/// Claude's tool-name form of an MCP server name.
pub fn mcp_prefix(server: &str) -> String {
    let s: String = server.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    format!("mcp__{s}")
}

/// Settings for the `claude` wrapper: our hooks plus deny rules for what's switched off.
pub fn settings_json() -> String {
    let mut v: Value = serde_json::from_str(&claude_ide::hook_settings_json()).unwrap_or_else(|_| json!({}));
    let off = disabled();
    let mut deny: Vec<String> = hidden_builtin_tools().iter().map(|t| format!("mcp__juan-terminal__{t}")).collect();
    deny.extend(off.iter().filter_map(|id| id.strip_prefix("mcp:")).map(mcp_prefix));
    if !deny.is_empty() {
        v["permissions"] = json!({"deny": deny});
    }
    v.to_string()
}

/// Rewrite the wrapper's settings file (if the shell integration created it).
fn refresh_settings() {
    let p = workspace_state::state_dir().join("claude-hooks.json");
    if p.exists() {
        let _ = std::fs::write(p, settings_json());
    }
}

fn move_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.exists() {
        return Ok(());
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    if to.exists() {
        std::fs::remove_dir_all(to)?;
    }
    std::fs::rename(from, to)
}

/// Switch a group on/off. Applies to Claude sessions started afterwards.
pub fn set_enabled(group: &Group, enabled: bool) -> std::io::Result<()> {
    if group.kind == Kind::Skill {
        for s in &group.items {
            let (on, off) = (skills_dir().join(s), disabled_skills_dir().join(s));
            if enabled { move_dir(&off, &on)? } else { move_dir(&on, &off)? }
        }
    }
    let mut set = disabled();
    if enabled {
        set.remove(&group.id);
    } else {
        set.insert(group.id.clone());
    }
    save(&set)?;
    refresh_settings();
    Ok(())
}

pub fn is_enabled(group: &Group, off: &BTreeSet<String>) -> bool {
    match group.kind {
        // The folder is the truth (it can be reinstalled/removed from elsewhere).
        Kind::Skill => group.items.iter().any(|s| skills_dir().join(s).join("SKILL.md").is_file()),
        _ => !off.contains(&group.id),
    }
}

/// Where an MCP server is configured (Claude Code's `-s` scopes).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum McpScope {
    /// `~/.claude.json` → `mcpServers`: every project.
    User,
    /// `~/.claude.json` → `projects.<repo>.mcpServers`: only that repo, only you.
    Local,
    /// `<repo>/.mcp.json`: checked into the repo.
    Project,
    /// A claude.ai connector (managed at claude.ai, not removable here).
    Account,
    /// Anything else `claude mcp list` reports (plugins…), not removable here.
    Other,
}

impl McpScope {
    pub fn flag(self) -> &'static str {
        match self {
            McpScope::User => "user",
            McpScope::Local => "local",
            McpScope::Project => "project",
            McpScope::Account | McpScope::Other => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            McpScope::User => "global",
            McpScope::Local => "local",
            McpScope::Project => ".mcp.json",
            McpScope::Account => "claude.ai",
            McpScope::Other => "plugin",
        }
    }

    /// Whether `claude mcp remove` can delete it.
    pub fn removable(self) -> bool {
        matches!(self, McpScope::User | McpScope::Local | McpScope::Project)
    }
}

#[derive(Clone, Debug)]
pub struct McpServer {
    pub name: String,
    pub scope: McpScope,
    /// Repo the server belongs to (local / project scope).
    pub repo: Option<PathBuf>,
    /// What it runs: the command line or the URL.
    pub target: String,
    /// Health from `claude mcp list` ("✔ Connected", "! Needs authentication"…), once checked.
    pub status: Option<String>,
}

impl McpServer {
    pub fn id(&self) -> String {
        format!("mcp:{}", self.name)
    }
}

fn target_of(v: &Value) -> String {
    if let Some(url) = v.get("url").and_then(|u| u.as_str()) {
        return url.to_string();
    }
    let mut parts: Vec<String> = v.get("command").and_then(|c| c.as_str()).map(|c| vec![c.to_string()]).unwrap_or_default();
    if let Some(args) = v.get("args").and_then(|a| a.as_array()) {
        parts.extend(args.iter().filter_map(|a| a.as_str().map(String::from)));
    }
    parts.join(" ")
}

/// Every MCP server Claude Code would load for these repos (ours excluded), user scope first.
pub fn mcp_servers(repos: &[PathBuf]) -> Vec<McpServer> {
    let mut out: Vec<McpServer> = Vec::new();
    let mut push = |map: Option<&Value>, scope: McpScope, repo: Option<&PathBuf>| {
        for (name, v) in map.and_then(|m| m.as_object()).into_iter().flatten() {
            if name == "juan-terminal" || out.iter().any(|s| &s.name == name && s.scope == scope && s.repo.as_ref() == repo) {
                continue;
            }
            out.push(McpServer { name: name.clone(), scope, repo: repo.cloned(), target: target_of(v), status: None });
        }
    };
    if let Some(cfg) = std::fs::read_to_string(home().join(".claude.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        push(cfg.get("mcpServers"), McpScope::User, None);
        for r in repos {
            push(cfg.get("projects").and_then(|p| p.get(r.to_string_lossy().as_ref())).and_then(|p| p.get("mcpServers")), McpScope::Local, Some(r));
        }
    }
    for r in repos {
        if let Some(v) = std::fs::read_to_string(r.join(".mcp.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            push(v.get("mcpServers"), McpScope::Project, Some(r));
        }
    }
    out
}

/// Local-scope servers (`~/.claude.json` → `projects.<dir>.mcpServers`) of these folders, first
/// definition of each name wins (ours excluded).
pub fn project_local_servers<'a>(dirs: impl IntoIterator<Item = &'a PathBuf>) -> Vec<(String, Value)> {
    let Some(cfg) = std::fs::read_to_string(home().join(".claude.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return Vec::new() };
    let mut out: Vec<(String, Value)> = Vec::new();
    for d in dirs {
        let Some(map) = cfg.get("projects").and_then(|p| p.get(d.to_string_lossy().as_ref())).and_then(|p| p.get("mcpServers")).and_then(Value::as_object) else { continue };
        for (name, def) in map {
            if name != "juan-terminal" && !out.iter().any(|(n, _)| n == name) {
                out.push((name.clone(), def.clone()));
            }
        }
    }
    out
}

/// A server's entry in its config file (`~/.claude.json` or the repo's `.mcp.json`).
pub fn server_definition(server: &McpServer) -> Option<Value> {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let def = match (server.scope, &server.repo) {
        (McpScope::User, _) => read(home().join(".claude.json"))?.get("mcpServers")?.get(&server.name)?.clone(),
        (McpScope::Local, Some(r)) => read(home().join(".claude.json"))?.get("projects")?.get(r.to_string_lossy().as_ref())?.get("mcpServers")?.get(&server.name)?.clone(),
        (McpScope::Project, Some(r)) => read(r.join(".mcp.json"))?.get("mcpServers")?.get(&server.name)?.clone(),
        _ => return None,
    };
    Some(def)
}

/// Parse `claude mcp list`: `name: target - status` per line.
pub fn parse_mcp_list(out: &str) -> Vec<McpServer> {
    out.lines()
        .filter_map(|l| {
            let (name, rest) = l.trim().split_once(": ")?;
            let (target, status) = rest.rsplit_once(" - ")?;
            let target = target.trim_end_matches(" (HTTP)").trim_end_matches(" (SSE)").trim().to_string();
            let scope = if name.starts_with("claude.ai ") { McpScope::Account } else { McpScope::Other };
            Some(McpServer { name: name.to_string(), scope, repo: None, target, status: Some(status.trim().to_string()) })
        })
        .collect()
}

fn cli_cache_file() -> PathBuf {
    workspace_state::state_dir().join("mcp-status.json")
}

/// The last `claude mcp list` seen for `cwd`: shown at once while a new one runs.
pub fn cached_cli_servers(cwd: Option<&Path>) -> Vec<McpServer> {
    let key = cwd.map(Path::to_path_buf).unwrap_or_else(home).display().to_string();
    let v: Value = std::fs::read_to_string(cli_cache_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
    v.get(&key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let name = e["name"].as_str()?.to_string();
                    let scope = if e["account"].as_bool() == Some(true) { McpScope::Account } else { McpScope::Other };
                    Some(McpServer { name, scope, repo: None, target: e["target"].as_str().unwrap_or("").into(), status: e["status"].as_str().map(String::from) })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Keep this `claude mcp list` result for the next time the panel opens.
pub fn save_cli_servers(cwd: Option<&Path>, servers: &[McpServer]) {
    let key = cwd.map(Path::to_path_buf).unwrap_or_else(home).display().to_string();
    let mut v: Value = std::fs::read_to_string(cli_cache_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    v[key] = servers.iter().map(|s| json!({"name": s.name, "target": s.target, "status": s.status, "account": s.scope == McpScope::Account})).collect();
    let _ = std::fs::write(cli_cache_file(), v.to_string());
}

/// `claude mcp list` run in `cwd` (slow: it health-checks every server). Empty on failure.
pub fn cli_servers(cwd: Option<&Path>) -> Vec<McpServer> {
    let cwd = cwd.map(Path::to_path_buf).unwrap_or_else(home);
    run_claude(&["mcp".into(), "list".into()], &cwd).map(|o| parse_mcp_list(&o)).unwrap_or_default()
}

/// Switch an MCP server on/off for Claude sessions started in Fragua.
pub fn set_mcp_enabled(name: &str, enabled: bool) -> std::io::Result<()> {
    let g = Group { id: format!("mcp:{name}"), name: name.into(), desc: String::new(), kind: Kind::Mcp, items: vec![name.into()] };
    set_enabled(&g, enabled)
}

fn run_claude(args: &[String], cwd: &Path) -> anyhow::Result<String> {
    let claude = crate::moli::claude_bin().ok_or_else(|| anyhow::anyhow!("`claude` not found in PATH"))?;
    let out = crate::sys::command(claude).args(args).current_dir(cwd).stdin(std::process::Stdio::null()).output()?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        let err = text(&out.stderr);
        anyhow::bail!("{}", if err.is_empty() { text(&out.stdout) } else { err })
    }
}

/// `claude mcp remove -s <scope> <name>` (run in the repo for local/project scope).
pub fn remove_mcp(server: &McpServer) -> anyhow::Result<()> {
    let cwd = server.repo.clone().unwrap_or_else(home);
    run_claude(&["mcp".into(), "remove".into(), "-s".into(), server.scope.flag().into(), server.name.clone()], &cwd)?;
    // Forget its off switch, so a reinstall under the same name starts on.
    let mut set = disabled();
    if set.remove(&server.id()) {
        let _ = save(&set);
        refresh_settings();
    }
    Ok(())
}

/// Move a server between global (user) and this project (local in `repo`): its definition is
/// re-added in the other scope, then removed from the old one.
pub fn move_mcp(server: &McpServer, to_global: bool, repo: Option<&Path>) -> anyhow::Result<()> {
    let def = server_definition(server).ok_or_else(|| anyhow::anyhow!("No encuentro la configuración de {}", server.name))?;
    let (scope, cwd) = if to_global { ("user", home()) } else { ("local", repo.map(Path::to_path_buf).ok_or_else(|| anyhow::anyhow!("Este proyecto no tiene repositorio"))?) };
    run_claude(&["mcp".into(), "add-json".into(), "-s".into(), scope.into(), server.name.clone(), def.to_string()], &cwd)?;
    let old = server.repo.clone().unwrap_or_else(home);
    run_claude(&["mcp".into(), "remove".into(), "-s".into(), server.scope.flag().into(), server.name.clone()], &old)?;
    Ok(())
}

/// The `claude` arguments that install a server: a full `claude mcp add …` pasted as is, a URL
/// (HTTP transport) or a command line (stdio).
pub fn add_args(name: &str, target: &str, scope: McpScope) -> Result<Vec<String>, String> {
    let target = target.trim();
    let name = name.trim();
    if let Some(rest) = target.strip_prefix("claude ") {
        let args = shlex::split(rest).ok_or("Unbalanced quotes in the command")?;
        if args.first().map(String::as_str) != Some("mcp") || args.get(1).map(String::as_str) != Some("add") && args.get(1).map(String::as_str) != Some("add-json") {
            return Err("Only `claude mcp add …` commands can be pasted here".into());
        }
        return Ok(args);
    }
    // "Meta ads" → "meta-ads": Claude's names can't have spaces.
    let name = &name.split_whitespace().collect::<Vec<_>>().join("-");
    if name.is_empty() {
        return Err("Ponle un nombre al servidor".into());
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') {
        return Err("Nombre: solo letras, números, - _ .".into());
    }
    if target.is_empty() {
        return Err("Pon la URL o el comando que inicia el servidor".into());
    }
    let mut args: Vec<String> = ["mcp", "add", "-s", scope.flag()].map(String::from).to_vec();
    if target.starts_with("http://") || target.starts_with("https://") {
        let transport = if target.trim_end_matches('/').ends_with("/sse") { "sse" } else { "http" };
        args.extend(["--transport".into(), transport.into(), name.into(), target.into()]);
    } else {
        let cmd = shlex::split(target).filter(|c| !c.is_empty()).ok_or("Unbalanced quotes in the command")?;
        args.extend([name.to_string(), "--".into()]);
        args.extend(cmd);
    }
    Ok(args)
}

/// Install a server with `claude mcp add` (in the repo for local/project scope).
pub fn add_mcp(args: &[String], repo: Option<&Path>) -> anyhow::Result<String> {
    let cwd = repo.map(Path::to_path_buf).unwrap_or_else(home);
    run_claude(args, &cwd)
}

#[cfg(test)]
mod tests {
    use super::{McpScope, add_args, mcp_prefix, parse_mcp_list};

    #[test]
    fn parses_mcp_list() {
        let out = "Checking MCP server health…\n\nclaude.ai Gmail: https://gmailmcp.googleapis.com/mcp/v1 - ✔ Connected\nblokay: https://app.blokay.com/mcp (HTTP) - ✔ Connected\nfs: npx -y @mcp/fs - ✗ Failed to connect\n";
        let v = parse_mcp_list(out);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].name.as_str(), v[0].scope), ("claude.ai Gmail", McpScope::Account));
        assert_eq!((v[1].target.as_str(), v[1].status.as_deref()), ("https://app.blokay.com/mcp", Some("✔ Connected")));
        assert_eq!((v[2].target.as_str(), v[2].scope), ("npx -y @mcp/fs", McpScope::Other));
        assert_eq!(mcp_prefix("claude.ai Gmail"), "mcp__claude_ai_Gmail");
    }

    #[test]
    fn add_commands() {
        assert_eq!(add_args("ctx", "https://mcp.example.com/mcp", McpScope::User).unwrap(), ["mcp", "add", "-s", "user", "--transport", "http", "ctx", "https://mcp.example.com/mcp"]);
        assert_eq!(add_args("fs", "npx -y @mcp/fs \"/a b\"", McpScope::Local).unwrap(), ["mcp", "add", "-s", "local", "fs", "--", "npx", "-y", "@mcp/fs", "/a b"]);
        assert_eq!(add_args("", "claude mcp add x -- y", McpScope::User).unwrap(), ["mcp", "add", "x", "--", "y"]);
        assert!(add_args("", "npx x", McpScope::User).is_err());
        assert!(add_args("a", "claude rm -rf", McpScope::User).is_err());
        assert_eq!(add_args("Meta ads", "https://mcp.facebook.com/ads", McpScope::Local).unwrap()[6], "Meta-ads");
    }

    #[test]
    fn prefix() {
        assert_eq!(mcp_prefix("blokay"), "mcp__blokay");
        assert_eq!(mcp_prefix("my server.v2"), "mcp__my_server_v2");
    }
}
