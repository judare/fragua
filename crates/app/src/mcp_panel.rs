//! MCP servers under the Claude sessions board: what Claude Code loads here, a switch per
//! server (off = denied in sessions started in Fragua), delete (`claude mcp remove`), install
//! (`claude mcp add`, from a URL, a command or a pasted `claude mcp add …`), global ↔ project
//! scope, and sign-in through Claude (`/mcp`). Each row shows the site's favicon; servers that
//! aren't connected (off, failing or waiting for a login) go in a collapsed "Inactivos" group.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use gpui::{ClickEvent, Context, Entity, EventEmitter, Focusable, FontWeight, PromptLevel, Render, SharedString, Window, div, prelude::*, px};

use crate::claude_tools::{self, McpScope, McpServer};
use crate::git_panel::icon_action;
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;

struct AddForm {
    name: Entity<TextInput>,
    target: Entity<TextInput>,
    /// Global (user) or only this project (local: project root, else first repo).
    global: bool,
}

pub struct McpPanel {
    /// Project root (if any) then its repositories: where local / `.mcp.json` servers live.
    repos: Vec<PathBuf>,
    loaded: bool,
    servers: Vec<McpServer>,
    /// Last `claude mcp list` (claude.ai connectors, plugins, health).
    cli: Vec<McpServer>,
    checking: bool,
    off: BTreeSet<String>,
    open: Option<usize>,
    form: Option<AddForm>,
    busy: Option<String>,
    message: Option<(String, bool)>,
    /// Server whose row shows the busy line and the message (an action started there).
    message_for: Option<String>,
    /// Favicon per site domain: `None` once looked for and not found (or still fetching).
    icons: HashMap<String, Option<PathBuf>>,
    /// The "Inactivos" group is expanded.
    show_inactive: bool,
}

/// Connected and switched on (unknown health counts as active until `claude mcp list` says).
fn is_active(s: &McpServer, off: &BTreeSet<String>) -> bool {
    !off.contains(&s.id()) && s.status.as_deref().is_none_or(|st| st.contains("Connected") || st.starts_with('✔'))
}

impl McpPanel {
    pub fn new() -> Self {
        Self {
            repos: Vec::new(),
            loaded: false,
            servers: Vec::new(),
            cli: Vec::new(),
            checking: false,
            off: BTreeSet::new(),
            open: None,
            form: None,
            busy: None,
            message: None,
            message_for: None,
            icons: HashMap::new(),
            show_inactive: false,
        }
    }

    /// Cheap when the repos didn't change (the board repaints every second).
    pub fn set_repos(&mut self, repos: Vec<PathBuf>, cx: &mut Context<Self>) {
        if repos != self.repos || !self.loaded {
            self.repos = repos;
            self.loaded = true;
            // Last known state at once; `check` updates it.
            self.cli = claude_tools::cached_cli_servers(self.repos.first().map(PathBuf::as_path));
            self.refresh();
            self.load_icons(cx);
            self.check(cx);
        }
    }

    /// Re-run `claude mcp list` in the background.
    fn check(&mut self, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        let cwd = self.repos.first().cloned();
        cx.spawn(async move |this, cx| {
            let cli = cx
                .background_executor()
                .spawn(async move {
                    let cli = claude_tools::cli_servers(cwd.as_deref());
                    // An empty result is a failed run (`claude` missing, timeout): keep the old one.
                    if !cli.is_empty() {
                        claude_tools::save_cli_servers(cwd.as_deref(), &cli);
                    }
                    cli
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                if !cli.is_empty() {
                    this.cli = cli;
                }
                this.refresh();
                this.load_icons(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Config files (instant) plus what the last `claude mcp list` added.
    fn refresh(&mut self) {
        let mut servers = claude_tools::mcp_servers(&self.repos);
        for s in &mut servers {
            s.status = self.cli.iter().find(|c| c.name == s.name).and_then(|c| c.status.clone());
        }
        let extra: Vec<McpServer> = self.cli.iter().filter(|c| !servers.iter().any(|s| s.name == c.name)).cloned().collect();
        servers.extend(extra);
        self.servers = servers;
        self.off = claude_tools::disabled();
        if self.open.is_some_and(|i| i >= self.servers.len()) {
            self.open = None;
        }
    }

    /// Favicons of the servers' sites: the saved one, else fetched once in the background.
    fn load_icons(&mut self, cx: &mut Context<Self>) {
        for s in &self.servers {
            let Some(domain) = site_domain(&s.target) else { continue };
            if self.icons.contains_key(&domain) {
                continue;
            }
            if let Some(p) = crate::plugins::browser::favicon::cached(&domain) {
                self.icons.insert(domain, Some(p));
                continue;
            }
            self.icons.insert(domain.clone(), None);
            cx.spawn(async move |this, cx| {
                let d = domain.clone();
                let got = cx.background_executor().spawn(async move { fetch_icon(&d) }).await;
                if got.is_some() {
                    let _ = this.update(cx, |this, cx| {
                        this.icons.insert(domain, got);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(s) = self.servers.get(ix).cloned() else { return };
        self.message_for = None;
        let on = !self.off.contains(&s.id());
        self.message = Some(match claude_tools::set_mcp_enabled(&s.name, !on) {
            Ok(()) => (format!("{} {}. Aplica a las sesiones de Claude que abras desde ahora.", s.name, if on { "apagado" } else { "encendido" }), false),
            Err(e) => (format!("{}: {e}", s.name), true),
        });
        self.refresh();
        cx.notify();
    }

    fn confirm_remove(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.servers.get(ix).cloned() else { return };
        self.message_for = None;
        let detail = format!(
            "Ejecuta: claude mcp remove -s {} {}{}",
            s.scope.flag(),
            s.name,
            match (&s.scope, &s.repo) {
                (McpScope::Project, Some(r)) => format!("\n\nLo borra de {}", r.join(".mcp.json").display()),
                _ => String::new(),
            }
        );
        let answer = window.prompt(PromptLevel::Warning, &format!("¿Eliminar el MCP «{}»?", s.name), Some(&detail), &["Eliminar", "Cancelar"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                let name = s.name.clone();
                this.run(format!("Eliminando {name}…"), cx, move || claude_tools::remove_mcp(&s).map(|()| format!("{name} eliminado.")));
            });
        })
        .detach();
    }

    /// Run a `claude mcp …` job off the UI thread, then re-read the config.
    fn run(&mut self, label: String, cx: &mut Context<Self>, job: impl FnOnce() -> anyhow::Result<String> + Send + 'static) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label);
        self.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { job() }).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                let ok = result.is_ok();
                this.message = Some(match result {
                    Ok(m) => (m, false),
                    Err(e) => (e.to_string(), true),
                });
                if ok {
                    this.form = None;
                }
                this.refresh();
                this.check(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Global ↔ this project, for servers in the config files.
    fn move_scope(&mut self, ix: usize, to_global: bool, cx: &mut Context<Self>) {
        let Some(s) = self.servers.get(ix).cloned() else { return };
        self.message_for = Some(s.name.clone());
        let repo = self.repos.first().cloned();
        let name = s.name.clone();
        self.run(format!("Moviendo {name}…"), cx, move || {
            claude_tools::move_mcp(&s, to_global, repo.as_deref()).map(|()| format!("{name} ahora es {}.", if to_global { "global" } else { "de este proyecto" }))
        });
    }

    fn open_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            self.form = None;
            cx.notify();
            return;
        }
        let name = cx.new(|cx| TextInput::new("nombre (ej. context7)", cx));
        let target = cx.new(|cx| TextInput::new("URL, comando o «claude mcp add …»", cx));
        for input in [&name, &target] {
            cx.subscribe(input, |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Submit { .. } => this.install(cx),
                TextInputEvent::Cancel => {
                    this.form = None;
                    cx.notify();
                }
                TextInputEvent::Changed => {}
            })
            .detach();
        }
        window.focus(&name.focus_handle(cx));
        self.form = Some(AddForm { name, target, global: true });
        self.message = None;
        cx.notify();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        self.message_for = None;
        let Some(f) = &self.form else { return };
        let (name, target) = (f.name.read(cx).content.clone(), f.target.read(cx).content.clone());
        let repo = (!f.global).then(|| self.repos.first().cloned()).flatten();
        if !f.global && repo.is_none() {
            self.message = Some(("Este proyecto no tiene repositorio: instálalo global.".into(), true));
            cx.notify();
            return;
        }
        let scope = if f.global { McpScope::User } else { McpScope::Local };
        let args = match claude_tools::add_args(&name, &target, scope) {
            Ok(a) => a,
            Err(e) => {
                self.message = Some((e, true));
                cx.notify();
                return;
            }
        };
        let shown = if name.trim().is_empty() { "MCP".to_string() } else { name.trim().to_string() };
        self.run(format!("Instalando {shown}…"), cx, move || {
            claude_tools::add_mcp(&args, repo.as_deref()).map(|_| format!("{shown} instalado. Aplica a las sesiones de Claude que abras desde ahora."))
        });
    }

    fn render_form(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let f = self.form.as_ref()?;
        let field = |input: Entity<TextInput>| {
            div().px(px(8.)).py(px(4.)).rounded(px(5.)).border_1().border_color(theme::rgb(theme::BORDER)).bg(theme::rgb(theme::EDITOR_BG)).text_size(px(12.)).child(input)
        };
        let scope_btn = |id: &'static str, label: &'static str, active: bool, global: bool| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(2.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(11.))
                .when(active, |d| d.bg(theme::rgb(theme::SELECTED)).text_color(theme::rgb(theme::TEXT)))
                .when(!active, |d| d.text_color(theme::rgb(theme::TEXT_FAINT)).hover(|s| s.text_color(theme::rgb(theme::TEXT))))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(f) = &mut this.form {
                        f.global = global;
                    }
                    cx.notify();
                }))
                .child(label)
        };
        let busy = self.busy.is_some();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .mx(px(10.))
                .mb(px(6.))
                .p(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme::rgb(theme::BORDER))
                .child(field(f.name.clone()))
                .child(field(f.target.clone()))
                .child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child("https://… (HTTP), npx -y paquete (stdio), o pega un «claude mcp add …» completo."))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(scope_btn("mcp-scope-global", "Global", f.global, true))
                        .child(scope_btn("mcp-scope-local", "Este proyecto", !f.global, false))
                        .child(div().flex_1())
                        .child(
                            div()
                                .id("mcp-install")
                                .px(px(10.))
                                .py(px(3.))
                                .rounded(px(5.))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .bg(theme::rgb(if busy { 0x3a3d44 } else { 0x2f7d4f }))
                                .text_color(theme::rgb(0xffffff))
                                .when(!busy, |d| d.cursor_pointer())
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.install(cx)))
                                .child(if busy { "Instalando…" } else { "Instalar" }),
                        ),
                )
                .when_some(self.message.clone(), |d, (m, err)| d.child(note(m, err)))
                .into_any_element(),
        )
    }

    /// Scope (global / this project), sign-in through Claude, and this row's feedback.
    fn render_actions(&self, ix: usize, s: &McpServer, cx: &mut Context<Self>) -> gpui::Div {
        let faint = |t: &'static str| div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(t);
        let mut col = div().flex().flex_col().gap(px(4.)).py(px(4.));
        if matches!(s.scope, McpScope::User | McpScope::Local) {
            let global = s.scope == McpScope::User;
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(faint("Alcance").mr(px(2.)))
                    .child(chip(("mcp-global", ix), "Global", global).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if !global && this.busy.is_none() {
                            this.move_scope(ix, true, cx);
                        }
                    })))
                    .child(chip(("mcp-local", ix), "Este proyecto", !global).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if global && this.busy.is_none() {
                            this.move_scope(ix, false, cx);
                        }
                    }))),
            );
        }
        // Asking for a login: Claude Code signs it in (its /mcp menu).
        if s.status.as_deref().is_some_and(|st| st.contains("auth")) && s.scope != McpScope::Account {
            let cwd = s.repo.clone().or_else(|| self.repos.first().cloned());
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(chip(("mcp-claude-login", ix), "Conectar en Claude", false).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(McpPanelEvent::SignInWithClaude { cwd: cwd.clone() });
                    })))
                    .child(faint("Abre Claude en /mcp: elige el servidor → Authenticate.")),
            );
        }
        if self.message_for.as_deref() == Some(s.name.as_str()) {
            if let Some(b) = &self.busy {
                col = col.child(div().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(SharedString::from(b.clone())));
            }
            if let Some((m, err)) = self.message.clone() {
                col = col.child(note(m, err));
            }
        }
        col
    }

    fn render_server(&self, ix: usize, s: &McpServer, cx: &mut Context<Self>) -> gpui::AnyElement {
        let on = !self.off.contains(&s.id());
        let open = self.open == Some(ix);
        let needs_auth = s.status.as_deref().is_some_and(|st| st.contains("auth"));
        let failed = s.status.as_deref().is_some_and(|st| st.contains("Failed") || st.starts_with('✗'));
        let dot = if !on { 0x5c6370 } else if failed { 0xe06c75 } else if needs_auth { 0xe5c07b } else { 0x98c379 };
        let removable = s.scope.removable();
        let shown = s.name.strip_prefix("claude.ai ").unwrap_or(&s.name).to_string();
        let icon: gpui::AnyElement = match site_domain(&s.target).and_then(|d| self.icons.get(&d).cloned().flatten()) {
            Some(p) => gpui::img(p).size(px(14.)).flex_none().rounded(px(3.)).when(!on, |d| d.opacity(0.5)).into_any_element(),
            None => {
                let path = if site_domain(&s.target).is_some() { "icons/globe.svg" } else { "icons/terminal.svg" };
                gpui::svg().path(path).size(px(14.)).flex_none().text_color(theme::rgb(theme::TEXT_FAINT)).into_any_element()
            }
        };
        let row = div()
            .id(("mcp-row", ix))
            .group("mcp-row")
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(14.))
            .pr(px(12.))
            .h(px(28.))
            .cursor_pointer()
            .hover(|st| st.bg(theme::rgb(theme::HOVER)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open = if this.open == Some(ix) { None } else { Some(ix) };
                cx.notify();
            }))
            .child(div().size(px(7.)).flex_none().rounded_full().bg(theme::rgb(dot)))
            .child(icon)
            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.5)).text_color(theme::rgb(if on { theme::TEXT } else { theme::TEXT_FAINT })).child(shown))
            .child(div().flex_none().text_size(px(10.5)).text_color(theme::rgb(if needs_auth && on { 0xe5c07b } else { theme::TEXT_FAINT })).child(if needs_auth { "requiere login" } else { s.scope.label() }))
            .when(removable, |d| {
                d.child(
                    div()
                        .id(("mcp-del", ix))
                        .flex_none()
                        .invisible()
                        .group_hover("mcp-row", |st| st.visible())
                        .p(px(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|st| st.bg(theme::rgb(theme::SELECTED)))
                        .tooltip(|_, cx| cx.new(|_| crate::git_panel::Tooltip("Eliminar")).into())
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.confirm_remove(ix, window, cx);
                        }))
                        .child(gpui::svg().path("icons/trash.svg").size(px(12.)).text_color(theme::rgb(theme::TEXT_MUTED))),
                )
            })
            .child(
                div()
                    .id(("mcp-sw", ix))
                    .cursor_pointer()
                    .child(crate::tools_panel::switch(on))
                    .tooltip(move |_, cx| cx.new(|_| crate::git_panel::Tooltip(if on { "Apagar para nuevas sesiones" } else { "Encender" })).into())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle(ix, cx);
                    })),
            );
        if !open {
            return row.into_any_element();
        }
        let faint = |t: String| div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(t);
        let mut body = div().flex().flex_col().gap(px(2.)).pl(px(51.)).pr(px(12.)).pb(px(6.));
        body = body.child(div().text_size(px(11.)).font_family(theme::MONO_FONT).text_color(theme::rgb(theme::TEXT_MUTED)).child(s.target.clone()));
        if let Some(st) = &s.status {
            body = body.child(faint(st.clone()));
        }
        if s.scope == McpScope::Account {
            body = body.child(faint("Conector de claude.ai: se conecta o quita en claude.ai → Settings → Connectors.".into()));
        }
        body = body.child(self.render_actions(ix, s, cx));
        if let Some(r) = &s.repo {
            body = body.child(faint(r.display().to_string()));
        }
        body = body.child(div().text_size(px(10.5)).font_family(theme::MONO_FONT).text_color(theme::rgb(theme::TEXT_FAINT)).child(format!("{}__*", claude_tools::mcp_prefix(&s.name))));
        div().flex().flex_col().child(row).child(body).into_any_element()
    }
}

/// An error or confirmation line.
fn note(m: String, err: bool) -> gpui::Div {
    div()
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.))
        .bg(theme::rgb(if err { 0x3a1f22 } else { 0x1d2b22 }))
        .text_size(px(11.5))
        .text_color(theme::rgb(if err { 0xf0b3b8 } else { 0xa8d8a0 }))
        .child(m)
}

/// A small text button.
fn chip(id: impl Into<gpui::ElementId>, label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(7.))
        .py(px(1.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(11.))
        .border_1()
        .border_color(theme::rgb(theme::BORDER))
        .when(active, |d| d.bg(theme::rgb(theme::SELECTED)).text_color(theme::rgb(theme::TEXT)))
        .when(!active, |d| d.text_color(theme::rgb(theme::TEXT_MUTED)).hover(|s| s.text_color(theme::rgb(theme::TEXT))))
        .child(label)
}

/// The site behind an HTTP server: `https://mcp.facebook.com/ads` → `facebook.com`
/// (`x.co.uk` style domains keep three labels). `None` for stdio servers.
fn site_domain(target: &str) -> Option<String> {
    let rest = target.strip_prefix("https://").or_else(|| target.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next()?.split(':').next()?.to_ascii_lowercase();
    if host.is_empty() || host.parse::<std::net::IpAddr>().is_ok() || host == "localhost" {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let keep = match labels.as_slice() {
        [.., second, tld] if tld.len() == 2 && ["co", "com", "org", "net", "gov", "edu", "ac"].contains(second) => 3,
        _ => 2,
    };
    let domain = labels[labels.len().saturating_sub(keep)..].join(".");
    // API hosts without a home page of their own.
    Some(if domain == "googleapis.com" { "google.com".into() } else { domain })
}

/// `name="value"` of an HTML tag (any quotes or none).
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before = lower[..at].chars().last();
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let rest = tag[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        return Some(match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or("").to_string(),
            _ => rest.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or("").to_string(),
        });
    }
    None
}

/// The site's icons from its home page (`<link rel=icon>`), then `/favicon.ico`; saved in the
/// browser's favicon cache. Blocking.
fn fetch_icon(domain: &str) -> Option<PathBuf> {
    use std::io::Read;
    let origin = format!("https://{domain}");
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(8))).build().into();
    let mut html = String::new();
    if let Ok(mut r) = agent.get(&origin).header("User-Agent", "Mozilla/5.0 (Macintosh) Fragua").call() {
        let _ = r.body_mut().as_reader().take(512 * 1024).read_to_string(&mut html);
    }
    let lower = html.to_ascii_lowercase();
    let mut links = Vec::new();
    let mut from = 0;
    while let Some(i) = lower[from..].find("<link") {
        let start = from + i;
        let end = lower[start..].find('>').map(|e| start + e).unwrap_or(lower.len());
        let tag = &html[start..end];
        from = end;
        if !attr(tag, "rel").is_some_and(|r| r.to_ascii_lowercase().contains("icon")) {
            continue;
        }
        let Some(href) = attr(tag, "href").filter(|h| !h.is_empty() && !h.starts_with("data:")) else { continue };
        let href = if href.starts_with("http") {
            href
        } else if let Some(h) = href.strip_prefix("//") {
            format!("https://{h}")
        } else {
            format!("{origin}/{}", href.trim_start_matches('/'))
        };
        links.push((href, attr(tag, "sizes").unwrap_or_default(), attr(tag, "type").unwrap_or_default()));
    }
    let candidates = crate::plugins::browser::favicon::rank(links);
    crate::plugins::browser::favicon::fetch(domain, &origin, &candidates)
}

/// Asks the workspace for what the panel can't do itself.
pub enum McpPanelEvent {
    /// Open a Claude terminal in `cwd` on `/mcp`, where Claude Code signs in its servers.
    SignInWithClaude { cwd: Option<PathBuf> },
}

impl EventEmitter<McpPanelEvent> for McpPanel {}

impl Default for McpPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for McpPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (active, inactive): (Vec<usize>, Vec<usize>) = (0..self.servers.len()).partition(|&i| is_active(&self.servers[i], &self.off));
        let header = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(14.))
            .pt(px(10.))
            .pb(px(6.))
            .border_t_1()
            .border_color(theme::rgb(theme::BORDER))
            .child(div().flex_1().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT_FAINT)).child("MCP SERVERS"))
            .child(div().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(format!("{}/{}", active.len(), self.servers.len())))
            .when(self.checking, |d| d.child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child("revisando…")))
            .child(icon_action("mcp-refresh", "icons/fetch.svg", "Volver a leer").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.refresh();
                this.check(cx);
                cx.notify();
            })))
            .child(icon_action("mcp-add", "icons/plus.svg", "Instalar un MCP").on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_form(window, cx))));

        let mut list = div().flex().flex_col().pb(px(10.));
        // On top, where it's seen (the list can be long); inside the form or the row otherwise.
        if let Some((m, err)) = self.message.clone().filter(|_| self.form.is_none() && self.message_for.is_none()) {
            list = list.child(div().mx(px(12.)).my(px(3.)).child(note(m, err)));
        }
        if let Some(b) = self.busy.clone().filter(|_| self.form.is_none() && self.message_for.is_none()) {
            list = list.child(div().px(px(16.)).py(px(4.)).text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_MUTED)).child(b));
        }
        if let Some(form) = self.render_form(cx) {
            list = list.child(form);
        }
        if self.servers.is_empty() {
            list = list.child(div().px(px(16.)).py(px(4.)).text_size(px(12.)).text_color(theme::rgb(theme::TEXT_FAINT)).child("No hay MCPs instalados. Usa + para agregar uno."));
        }
        for &ix in &active {
            list = list.child(self.render_server(ix, &self.servers[ix], cx));
        }
        if !inactive.is_empty() {
            let expanded = self.show_inactive;
            list = list.child(
                div()
                    .id("mcp-inactive")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(14.))
                    .pr(px(12.))
                    .h(px(26.))
                    .mt(px(4.))
                    .cursor_pointer()
                    .hover(|st| st.bg(theme::rgb(theme::HOVER)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_inactive = !this.show_inactive;
                        cx.notify();
                    }))
                    .child(gpui::svg().path(if expanded { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(11.)).flex_none().text_color(theme::rgb(theme::TEXT_FAINT)))
                    .child(div().flex_1().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT_FAINT)).child("Inactivos"))
                    .child(div().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_FAINT)).child(inactive.len().to_string())),
            );
            if expanded {
                for &ix in &inactive {
                    list = list.child(self.render_server(ix, &self.servers[ix], cx));
                }
            }
        }
        div().flex().flex_col().child(header).child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{attr, site_domain};

    #[test]
    fn domains() {
        assert_eq!(site_domain("https://mcp.facebook.com/ads").as_deref(), Some("facebook.com"));
        assert_eq!(site_domain("https://mcp.axiom.co/mcp").as_deref(), Some("axiom.co"));
        assert_eq!(site_domain("https://api.example.co.uk:8443/x").as_deref(), Some("example.co.uk"));
        assert_eq!(site_domain("http://localhost:3000/mcp"), None);
        assert_eq!(site_domain("npx -y @mcp/fs"), None);
    }

    #[test]
    fn attrs() {
        let tag = r#"<link rel="icon" type='image/png' sizes=32x32 href="/fav.png""#;
        assert_eq!(attr(tag, "rel").as_deref(), Some("icon"));
        assert_eq!(attr(tag, "type").as_deref(), Some("image/png"));
        assert_eq!(attr(tag, "sizes").as_deref(), Some("32x32"));
        assert_eq!(attr(tag, "href").as_deref(), Some("/fav.png"));
    }
}

#[cfg(test)]
mod net_tests {
    /// Fetches real favicons (network): `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn fetches_favicons() {
        for d in ["facebook.com", "axiom.co", "linear.app", "blokay.com", "google.com"] {
            eprintln!("{d}: {:?}", super::fetch_icon(d));
        }
    }
}
