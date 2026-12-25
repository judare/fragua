//! Fragua: native development workspace (macOS; Windows in progress).
// Release builds on Windows are GUI apps: no console window behind Fragua.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// Stubs for macOS-only features leave some helpers unused elsewhere.
#![cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]

mod actions_panel;
mod asset_view;
#[cfg_attr(not(target_os = "macos"), path = "default_apps_stub.rs")]
mod default_apps;
mod folder_icons;
mod md_export;
mod md_images;
mod office;
mod pdf_view;
mod pptx_view;
mod brave;
mod calc;
mod claude_board;
mod claude_bridge;
mod claude_models;
mod claude_sessions;
mod claude_tools;
mod assets;
mod command_palette;
mod diff_view;
mod editor_view;
mod git_panel;
mod glass;
#[cfg_attr(not(target_os = "macos"), path = "hotkey_windows.rs")]
mod hotkey;
mod hover_preview;
mod language_servers;
mod launcher;
mod markdown_live;
mod mcp_panel;
mod moli;
mod plugins;
// Built-in plugins live in `plugins/<plugin>/`; re-exported here so `crate::<module>` paths
// keep working across the app.
use plugins::ai_usage::{usage_stats, usage_view};
use plugins::media::{music, music_engine, music_proxy, music_ui};
use plugins::two_factor::totp;
use plugins::website_blocker::{brave_guard, website_block};
use plugins::whatsapp::{chat_view, voice, wa_bridge, wa_gate, wa_mcp, wa_reply, wa_ui, whatsapp_panel};
mod ports;
#[cfg_attr(not(target_os = "macos"), path = "power_stub.rs")]
mod power;
mod quick_open;
mod remote_picker;
mod remote_project;
mod search_panel;
mod servers_panel;
mod shell_env;
mod shell_integration;
mod slash_menu;
mod tags_panel;
mod terminal_view;
mod text_area;
mod text_input;
mod theme;
mod updater;
mod tools_panel;
#[cfg_attr(not(target_os = "macos"), path = "video_player_stub.rs")]
mod video_player;
mod net;
mod sys;
#[cfg_attr(not(target_os = "macos"), path = "notify_stub.rs")]
mod notify;
mod workspace;
mod zoom_view;

use std::time::Instant;

use gpui::{
    App, Application, Bounds, KeyBinding, Menu, MenuItem, SystemMenuType, TitlebarOptions,
    WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use workspace::Workspace;
use workspace_state::StateStore;

/// Append to `<state>/logs/startup.log` (diagnosing launches that never show a window).
pub(crate) fn startup_log(line: &str) {
    use std::io::Write;
    let dir = workspace_state::state_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("startup.log")) {
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{ts} pid={} {line}", std::process::id());
    }
}

/// Write `<state>/mcp/<project>.json` registering our `--mcp-servers` stdio server for Claude
/// (dev servers of the project, SSH servers, ssh_exec, the user's Brave). Returns its path.
pub(crate) fn servers_mcp_config(project: &workspace_state::Project) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = workspace_state::state_dir().join("mcp");
    std::fs::create_dir_all(&dir).ok()?;
    let safe: String = project.id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let path = dir.join(format!("{safe}.json"));
    let mut servers = serde_json::Map::new();
    servers.insert("juan-terminal".into(), serde_json::json!({
        "type": "stdio",
        "command": exe.display().to_string(),
        "args": ["--mcp-servers"],
        "env": {"JT_PROJECT_ID": project.id, "JT_APP_PID": std::process::id().to_string()},
    }));
    // MCP servers of the active external plugins.
    servers.extend(plugins::mcp_servers());
    // Servers installed "for this project" (Claude's local scope) apply only to the exact folder
    // they were added in; Claude runs in the root or any repo, so every session gets all of them.
    for (name, def) in claude_tools::project_local_servers(project.root.iter().chain(project.repositories.iter().map(|r| &r.path))) {
        servers.entry(name).or_insert(def);
    }
    let body = serde_json::json!({"mcpServers": servers}).to_string();
    if std::fs::read_to_string(&path).ok().as_deref() != Some(body.as_str()) {
        std::fs::write(&path, body).ok()?;
    }
    Some(path)
}

fn main() {
    // Started by `ssh` as the tunnel to an AWS SSM server. Before askpass: ssh hands its
    // variables down to this process too.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == ssh_remote::ssm::PROXY_FLAG) {
        std::process::exit(ssh_remote::ssm::proxy_main(&args[2..]));
    }
    // Started by `ssh` as its SSH_ASKPASS helper (see ssh_remote::askpass): print the answer
    // the running Fragua gives and exit, before any GUI setup.
    if std::env::var_os(ssh_remote::askpass::TOKEN_ENV).is_some() {
        std::process::exit(ssh_remote::askpass::client_main());
    }
    // Windows: the app (and Claude, git, the shells it starts) look for ~ in HOME.
    #[cfg(windows)]
    if std::env::var_os("HOME").is_none()
        && let Some(profile) = std::env::var_os("USERPROFILE")
    {
        // SAFETY: first thing in main, before any other thread exists.
        unsafe { std::env::set_var("HOME", profile) };
    }
    // git textconv for Office documents: print the file as text.
    if args.get(1).map(|s| s.as_str()) == Some("--textconv") {
        match args.get(2).map(|p| office::to_text(std::path::Path::new(p))) {
            Some(Ok(t)) => print!("{t}"),
            Some(Err(e)) => println!("(couldn't read document: {e})"),
            None => {}
        }
        return;
    }
    // Still frames of a video part for a Claude terminal (video-editor plugin).
    if args.get(1).map(|s| s.as_str()) == Some("--video-still") {
        if let Err(e) = plugins::video_editor::cli::still(&args[2..]) {
            eprintln!("video-still: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--video-library") {
        if let Err(e) = plugins::video_editor::cli::library(&args[2..]) {
            eprintln!("video-library: {e}");
            std::process::exit(1);
        }
        return;
    }
    // PreToolUse hook of the read-only WhatsApp reply drafts.
    if args.get(1).map(|s| s.as_str()) == Some("--wa-tool-gate") {
        wa_gate::run();
        return;
    }
    // Stdio MCP server for Claude (spawned by `claude`, not a GUI launch).
    if std::env::args().any(|a| a == "--mcp-servers") {
        let project_id = std::env::var("JT_PROJECT_ID").unwrap_or_default();
        let app_pid: i32 = std::env::var("JT_APP_PID").ok().and_then(|p| p.parse().ok()).unwrap_or(0);
        let dev_servers = || {
            let roots: Vec<(String, std::path::PathBuf)> = workspace_state::StateStore::default_location()
                .load()
                .projects
                .into_iter()
                .find(|p| p.id == project_id)
                .map(|p| p.repositories.iter().map(|r| (r.name.clone(), r.path.clone())).chain(p.root.clone().map(|r| (p.name.clone(), r))).collect())
                .unwrap_or_default();
            ports::dev_servers_report(app_pid, &roots)
        };
        // Plugins switched off take their tools (and instructions) with them.
        let wa_on = plugins::enabled(plugins::WHATSAPP);
        // With the browser plugin on, Claude drives Fragua's own browser instead of Brave.
        let web_on = plugins::browser::enabled();
        let web_tools = if web_on { plugins::browser::mcp::tools() } else { brave::tools() };
        let tools = web_tools.into_iter().chain(if wa_on { wa_mcp::tools() } else { Vec::new() }).collect();
        let call = move |name: &str, args: &serde_json::Value| {
            let web = if web_on { plugins::browser::mcp::call(name, args) } else { brave::call(name, args) };
            web.or_else(|| if wa_on { wa_mcp::call(name, args) } else { None })
        };
        let hidden = claude_tools::hidden_builtin_tools();
        let off = claude_tools::disabled();
        let web_instructions = match (web_on, off.contains(claude_tools::web_group_id())) {
            (_, true) => "",
            (true, false) => plugins::browser::mcp::INSTRUCTIONS,
            (false, false) => brave::INSTRUCTIONS,
        };
        let instructions = format!("{web_instructions}{}", if off.contains("whatsapp") || !wa_on { "" } else { wa_mcp::INSTRUCTIONS });
        ssh_remote::mcp::serve_stdio_with(&ssh_remote::mcp::Extra { dev_servers: &dev_servers, tools, call: &call, instructions: &instructions, hidden: &hidden });
        return;
    }
    let started = Instant::now();
    let env_result = if shell_env::needs_import() { shell_env::import_login_env() } else { "skipped (terminal)" };
    startup_log(&format!("env import: {env_result} in {:?}", started.elapsed()));
    shell_env::ensure_common_paths();
    // "Vía Fragua" (MCP proxy) was removed: drop its routes and encrypted tokens if left over.
    let (proxy_dir, proxy_cfg) = (workspace_state::state_dir().join("mcp-proxy"), workspace_state::state_dir().join("mcp-proxy.json"));
    if proxy_dir.exists() || proxy_cfg.exists() {
        let _ = std::fs::remove_dir_all(&proxy_dir);
        let _ = std::fs::remove_file(&proxy_cfg);
        sys::secret_delete("Fragua MCP", "token-key");
    }
    // If launched from inside a Claude Code session (e.g. `open` run by Claude), don't pass
    // its session markers on to our terminals: they'd make `claude` there act as a child
    // session (no IDE auto-connect, transcript saving off).
    for (k, _) in std::env::vars_os().filter(|(k, _)| k.to_str().is_some_and(|k| k == "CLAUDECODE" || k.starts_with("CLAUDE_CODE_") || k == "CLAUDE_PID" || k == "CLAUDE_EFFORT")).collect::<Vec<_>>() {
        // SAFETY: still single-threaded here.
        unsafe { std::env::remove_var(k) };
    }
    let app = Application::new().with_assets(assets::Assets);
    // Files opened from Finder ("Open With", dropped on the Dock icon, `open -a`).
    let (open_tx, mut open_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    app.on_open_urls(move |urls| {
        let _ = open_tx.unbounded_send(urls);
    });
    app.run(move |cx: &mut App| {
        // Office documents and PDFs open here by default (once; Finder's choice wins after).
        std::thread::spawn(default_apps::claim_once);
        // Diffs of .docx/.xlsx/.pptx as text (git textconv through this binary).
        if let (Some(attrs), Ok(exe)) = (office::install_git_textconv(), std::env::current_exe()) {
            git_engine::set_office_textconv(attrs, format!("'{}' --textconv", exe.display().to_string().replace('\'', "'\\''")));
        }
        cx.spawn(async move |cx| {
            use futures::StreamExt;
            while let Some(urls) = open_rx.next().await {
                // whatsapp:// links from other apps open the chat here.
                for u in urls.iter().filter(|u| !u.starts_with("file:")) {
                    let _ = cx.update(|cx| plugins::whatsapp::wa_link::open_link(u, cx));
                }
                let paths: Vec<std::path::PathBuf> = urls.iter().filter_map(|u| file_url_to_path(u)).collect();
                if !paths.is_empty() && cx.update(|cx| open_paths_in_front_window(paths, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        bind_keys(cx);
        notify::init();
        plugins::brave_fab::fab::init(cx);
        // Idles while the plugin is off (it's off by default); the hotkey checks it on press.
        plugins::passwords::init(cx);
        // Hides the Dock, or puts it back if it was hidden and the option is now off.
        plugins::desktop::apply_dock();
        if plugins::browser::enabled() {
            plugins::browser::init(cx);
        }
        if plugins::enabled(plugins::WHATSAPP) {
            wa_bridge::init(cx);
        }
        net::init(cx);
        updater::init(cx);
        if plugins::enabled(plugins::MEDIA) {
            music::init(cx);
        }
        if plugins::enabled(plugins::CLIPBOARD) {
            plugins::clipboard::history::init(cx);
        }
        plugins::google::init_if_enabled(cx);
        music_ui::bind_keys(cx);
        text_input::bind_keys(cx);
        chat_view::bind_keys(cx);
        text_area::bind_keys(cx);
        editor_view::bind_keys(cx);
        search_panel::bind_keys(cx);
        quick_open::bind_keys(cx);
        remote_picker::bind_keys(cx);
        diff_view::bind_keys(cx);
        plugins::browser::page::bind_keys(cx);
        // Fallback when no window handles Quit (e.g. no window open).
        cx.on_action(|_: &workspace::Quit, cx| cx.quit());
        cx.set_menus(vec![
            Menu {
                name: "Fragua".into(),
                items: vec![
                    MenuItem::action("Settings…", workspace::OpenSettings),
                    MenuItem::separator(),
                    MenuItem::os_submenu("Services", SystemMenuType::Services),
                    MenuItem::separator(),
                    MenuItem::action("Quit Fragua", workspace::Quit),
                ],
            },
            Menu {
                name: "File".into(),
                items: vec![
                    MenuItem::action("New Window", workspace::NewWindow),
                    MenuItem::action("New File", workspace::NewFile),
                    MenuItem::action("New Word Document…", workspace::NewWordDocument),
                    MenuItem::action("New Excel Workbook…", workspace::NewSpreadsheet),
                    MenuItem::action("New PowerPoint Presentation…", workspace::NewPresentation),
                    MenuItem::action("New Terminal", workspace::NewTerminal),
                    MenuItem::action("Open Project…", workspace::OpenProject),
                    MenuItem::action("Add Repository…", workspace::AddRepository),
                    MenuItem::action("Keep Project Open 1 More Hour", workspace::ExtendProjectHours),
                    MenuItem::separator(),
                    MenuItem::action("Save", editor_view::Save),
                    MenuItem::action("Save All", workspace::SaveAll),
                    MenuItem::action("Toggle Autosave", workspace::ToggleAutosave),
                    MenuItem::separator(),
                    MenuItem::action("Close Editor", workspace::CloseEditor),
                    MenuItem::action("Close Terminal", workspace::CloseTerminal),
                ],
            },
            Menu {
                name: "Edit".into(),
                items: vec![
                    MenuItem::action("Undo", editor_view::Undo),
                    MenuItem::action("Redo", editor_view::Redo),
                    MenuItem::separator(),
                    MenuItem::action("Cut", editor_view::Cut),
                    MenuItem::action("Copy", editor_view::Copy),
                    MenuItem::action("Paste", editor_view::Paste),
                    MenuItem::action("Select All", editor_view::SelectAll),
                    MenuItem::separator(),
                    MenuItem::action("Find", editor_view::Find),
                    MenuItem::action("Go to Line", editor_view::GoToLine),
                    MenuItem::action("Toggle Comment", editor_view::ToggleComment),
                    MenuItem::separator(),
                    MenuItem::action("Clear Terminal", terminal_view::Clear),
                ],
            },
            Menu {
                name: "View".into(),
                items: {
                    let mut items = vec![
                        MenuItem::action("Toggle Sidebar", workspace::ToggleSidebar),
                        MenuItem::action("Toggle Terminal", workspace::ToggleTerminalPanel),
                        MenuItem::action("Toggle Light / Dark Theme", workspace::ToggleTheme),
                        MenuItem::action("Agent Usage", workspace::ShowUsage),
                        MenuItem::action("Música, podcasts y videos…", workspace::ToggleMusic),
                        MenuItem::action("Plugins", workspace::ShowPlugins),
                        MenuItem::action("Editor de video", workspace::ToggleVideoMode),
                        MenuItem::action("Cliente HTTP", workspace::OpenHttpClient),
                        MenuItem::action("Portapapeles", workspace::OpenClipboardHistory),
                        MenuItem::action("Agenda y correo", workspace::OpenAgenda),
                        MenuItem::action("Command Palette…", workspace::ToggleCommandPalette),
                        MenuItem::action("Reload Window", workspace::ReloadWindow),
                        MenuItem::action("Go to File…", workspace::ToggleQuickOpen),
                        MenuItem::action("Search in Project", workspace::SearchInProject),
                        MenuItem::action("Files", workspace::ShowFiles),
                        MenuItem::action("Git", workspace::ShowGit),
                        MenuItem::action("Tools", workspace::ShowTools),
                        MenuItem::separator(),
                        MenuItem::action("Lint Project (oxlint)", workspace::LintProject),
                        MenuItem::action("Format File (oxfmt)", workspace::FormatFile),
                        MenuItem::separator(),
                        MenuItem::action("New Claude Session", workspace::OpenClaude),
                    ];
                    if plugins::enabled(plugins::ORCA) {
                        items.push(MenuItem::action("New Orca Session", workspace::OpenOrca));
                    }
                    items.push(MenuItem::separator());
                    items.push(MenuItem::action("Bigger", workspace::IncreaseFontSize));
                    items.push(MenuItem::action("Smaller", workspace::DecreaseFontSize));
                    items.push(MenuItem::action("Actual Size", workspace::ResetFontSize));
                    items
                },
            },
            Menu {
                name: "Window".into(),
                items: vec![
                    MenuItem::action("Next Terminal", workspace::NextTerminal),
                    MenuItem::action("Previous Terminal", workspace::PreviousTerminal),
                ],
            },
        ]);

        let store = StateStore::default_location();
        let state = store.load();
        theme::set_light(state.light_theme);
        let bounds = state
            .window
            .filter(|w| w.width >= 400. && w.height >= 300.)
            .map(|w| Bounds::new(point(px(w.x), px(w.y)), size(px(w.width), px(w.height))))
            .unwrap_or_else(|| Bounds::centered(None, size(px(1200.), px(780.)), cx));

        let window = match open_workspace_window(store, state, bounds, true, cx) {
            Ok(w) => w,
            Err(err) => {
                eprintln!("Fragua: failed to open window: {err:#}");
                startup_log(&format!("failed to open window: {err:#}"));
                cx.quit();
                return;
            }
        };
        // ⌘Space anywhere: apps, URLs, projects, files (replaces Raycast/Spotlight).
        launcher::init(window, cx);

        // Closing the last window quits (state is saved on quit).
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);

        startup_log(&format!("window opened in {:?}", started.elapsed()));
        if std::env::var_os("JUAN_TERMINAL_TRACE_STARTUP").is_some() {
            eprintln!("startup: window opened in {:?}", started.elapsed());
        }
    });
}

/// `file:///a/b%20c` → `/a/b c`. Non-file URLs are ignored.
fn file_url_to_path(url: &str) -> Option<std::path::PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(b) = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let path = String::from_utf8(out).ok()?;
    let path = path.strip_suffix('/').filter(|p| !p.is_empty()).unwrap_or(&path);
    Some(std::path::PathBuf::from(path))
}

/// Open files in the frontmost workspace window (or the first one) and bring it forward.
fn open_paths_in_front_window(paths: Vec<std::path::PathBuf>, cx: &mut App) {
    let target = cx
        .active_window()
        .and_then(|w| w.downcast::<Workspace>())
        .or_else(|| workspace::workspace_windows(cx).into_iter().next());
    let Some(target) = target else { return };
    let _ = target.update(cx, |ws, window, cx| {
        ws.open_dropped(&paths, window, cx);
        window.activate_window();
    });
    cx.activate(true);
}

/// Open a workspace window. `primary` windows also save the window geometry and the active
/// project used at the next launch; other windows only save their own project.
pub(crate) fn open_workspace_window(
    store: StateStore,
    state: workspace_state::WorkspaceState,
    bounds: Bounds<gpui::Pixels>,
    primary: bool,
    cx: &mut App,
) -> anyhow::Result<gpui::WindowHandle<Workspace>> {
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Fragua".into()),
                // Windows keeps its native title bar (and its min/max/close buttons).
                appears_transparent: cfg!(target_os = "macos"),
                traffic_light_position: Some(point(px(14.), px(13.))),
            }),
            window_min_size: Some(size(px(480.), px(320.))),
            app_id: Some("dev.juan.terminal".into()),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Workspace::new(store, state, primary, window, cx)),
    )
}

/// Key binding written with macOS keys. Elsewhere ⌘ becomes Ctrl, and Ctrl+Shift in the
/// terminal (so plain Ctrl+C/V/K… still reach the shell, like Windows Terminal).
pub(crate) fn kb<A: gpui::Action>(keys: &str, action: A, context: Option<&str>) -> KeyBinding {
    if cfg!(target_os = "macos") {
        return KeyBinding::new(keys, action, context);
    }
    KeyBinding::new(&win_keys(keys, context == Some("Terminal")), action, context)
}

fn win_keys(keys: &str, terminal: bool) -> String {
    keys.split(' ')
        .map(|stroke| {
            let mut rest = stroke;
            let mut mods: Vec<&str> = Vec::new();
            loop {
                let Some(m) = ["cmd", "ctrl", "alt", "shift", "fn"].into_iter().find(|m| rest.len() > m.len() + 1 && rest.starts_with(m) && rest[m.len()..].starts_with('-')) else { break };
                mods.push(m);
                rest = &rest[m.len() + 1..];
            }
            if mods.contains(&"cmd") {
                mods.retain(|m| *m != "cmd");
                if !mods.contains(&"ctrl") {
                    mods.push("ctrl");
                }
                if terminal && !mods.contains(&"shift") {
                    mods.push("shift");
                }
            }
            mods.iter().map(|m| format!("{m}-")).collect::<String>() + rest
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn bind_keys(cx: &mut App) {
    use terminal_view as t;
    use workspace as w;
    cx.bind_keys([
        crate::kb("cmd-q", w::Quit, None),
        crate::kb("cmd-,", w::OpenSettings, Some("Workspace")),
        crate::kb("cmd-j", w::ToggleTerminalPanel, Some("Workspace")),
        crate::kb("cmd-p", w::ToggleQuickOpen, Some("Workspace")),
        crate::kb("cmd-shift-p", w::ToggleCommandPalette, Some("Workspace")),
        crate::kb("cmd-alt-t", w::ToggleTheme, Some("Workspace")),
        crate::kb("cmd-alt-v", w::ToggleVideoMode, Some("Workspace")),
        crate::kb("cmd-shift-u", w::ShowUsage, Some("Workspace")),
        crate::kb("cmd-shift-m", w::ToggleMusic, Some("Workspace")),
        crate::kb("cmd-shift-f", w::SearchInProject, Some("Workspace")),
        crate::kb("cmd-shift-e", w::ShowFiles, Some("Workspace")),
        crate::kb("cmd-shift-c", w::OpenClaude, Some("Workspace")),
        crate::kb("cmd-alt-o", w::OpenOrca, Some("Workspace")),
        crate::kb("cmd-shift-g", w::ShowGit, Some("Workspace")),
        crate::kb("cmd-shift-l", w::LintProject, Some("Workspace")),
        crate::kb("alt-shift-f", w::FormatFile, Some("Workspace")),
        crate::kb("cmd-w", w::CloseDiff, Some("DiffView")),
        crate::kb("ctrl-`", w::ToggleTerminalPanel, Some("Workspace")),
        crate::kb("cmd-alt-s", w::SaveAll, Some("Workspace")),
        crate::kb("cmd-w", w::CloseEditor, Some("Editor")),
        // WhatsApp chat tabs (their focus is in the chat, not an "Editor" context).
        crate::kb("cmd-w", w::CloseEditor, Some("ChatView")),
        crate::kb("ctrl-w", w::CloseEditor, Some("ChatView")),
        crate::kb("ctrl-tab", w::NextEditor, Some("ChatView")),
        crate::kb("ctrl-shift-tab", w::PreviousEditor, Some("ChatView")),
        crate::kb("cmd-shift-]", w::NextEditor, Some("ChatView")),
        crate::kb("cmd-shift-[", w::PreviousEditor, Some("ChatView")),
        crate::kb("cmd-shift-]", w::NextEditor, Some("Editor")),
        crate::kb("cmd-shift-[", w::PreviousEditor, Some("Editor")),
        crate::kb("ctrl-tab", w::NextEditor, Some("Editor")),
        crate::kb("ctrl-shift-tab", w::PreviousEditor, Some("Editor")),
        crate::kb("cmd-t", w::NewTerminal, Some("Workspace")),
        crate::kb("cmd-shift-b", w::NewBrowserTab, Some("Workspace")),
        crate::kb("cmd-shift-n", w::NewWindow, Some("Workspace")),
        crate::kb("cmd-n", w::NewFile, Some("Workspace")),
        crate::kb("cmd-w", w::CloseTerminal, Some("Workspace")),
        crate::kb("cmd-shift-]", w::NextTerminal, Some("Workspace")),
        crate::kb("cmd-shift-[", w::PreviousTerminal, Some("Workspace")),
        crate::kb("ctrl-tab", w::NextTerminal, Some("Workspace")),
        crate::kb("ctrl-shift-tab", w::PreviousTerminal, Some("Workspace")),
        crate::kb("cmd-o", w::OpenProject, Some("Workspace")),
        crate::kb("cmd-shift-o", w::AddRepository, Some("Workspace")),
        crate::kb("cmd-b", w::ToggleSidebar, Some("Workspace")),
        crate::kb("cmd-=", w::IncreaseFontSize, Some("Workspace")),
        crate::kb("cmd-+", w::IncreaseFontSize, Some("Workspace")),
        crate::kb("cmd--", w::DecreaseFontSize, Some("Workspace")),
        crate::kb("cmd-0", w::ResetFontSize, Some("Workspace")),
        crate::kb("cmd-c", t::Copy, Some("Terminal")),
        crate::kb("cmd-v", t::Paste, Some("Terminal")),
        crate::kb("cmd-k", t::Clear, Some("Terminal")),
        crate::kb("cmd-f", t::Find, Some("Terminal")),
        crate::kb("cmd-g", t::FindNext, Some("Terminal")),
        crate::kb("cmd-shift-g", t::FindPrevious, Some("Terminal")),
        crate::kb("shift-pageup", t::ScrollPageUp, Some("Terminal")),
        crate::kb("shift-pagedown", t::ScrollPageDown, Some("Terminal")),
        crate::kb("cmd-home", t::ScrollToTop, Some("Terminal")),
        crate::kb("cmd-end", t::ScrollToBottom, Some("Terminal")),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_decode() {
        assert_eq!(file_url_to_path("file:///Users/a/b%20c.txt"), Some("/Users/a/b c.txt".into()));
        assert_eq!(file_url_to_path("file://localhost/tmp/x/"), Some("/tmp/x".into()));
        assert_eq!(file_url_to_path("file:///%C3%B1.md"), Some("/ñ.md".into()));
        assert_eq!(file_url_to_path("https://x.com"), None);
    }

    #[test]
    fn shell_quoting() {
        use terminal_view::shell_quote;
        assert_eq!(shell_quote("/a/b.txt"), "/a/b.txt");
        assert_eq!(shell_quote("/a/b c.txt"), "'/a/b c.txt'");
        assert_eq!(shell_quote("/a/it's"), "'/a/it'\\''s'");
    }
}
