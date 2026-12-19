//! MCP servers under the Claude sessions board: what Claude Code loads here, a switch per
//! server (off = denied in sessions started in Fragua), delete (`claude mcp remove`) and
//! install (`claude mcp add`, from a URL, a command or a pasted `claude mcp add …`).
//! Each server can be reached directly by Claude or through Fragua (`mcp_proxy`), and then
//! connected per project, each project with its own account.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use gpui::{ClickEvent, Context, Entity, EventEmitter, Focusable, FontWeight, PromptLevel, Render, SharedString, Window, div, prelude::*, px};

use crate::claude_tools::{self, McpScope, McpServer};
use crate::git_panel::icon_action;
use crate::mcp_proxy::{self, Health, Route};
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
    /// Active project (id, name): where "Vía Fragua" connections are made.
    project: Option<(String, String)>,
    /// Servers routed through Fragua.
    routes: Vec<Route>,
    /// Health of the routed servers in the active project, by server name.
    health: HashMap<String, Health>,
    /// A sign-in is waiting for the browser (can be cancelled).
    logging_in: bool,
    /// Server whose row shows the busy line and the message (a connect started there).
    message_for: Option<String>,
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
            project: None,
            routes: Vec::new(),
            health: HashMap::new(),
            logging_in: false,
            message_for: None,
        }
    }

    /// Cheap when the repos didn't change (the board repaints every second).
    pub fn set_repos(&mut self, repos: Vec<PathBuf>, project: Option<(String, String)>, cx: &mut Context<Self>) {
        if repos != self.repos || project != self.project || !self.loaded {
            self.repos = repos;
            self.project = project;
            self.health.clear();
            self.loaded = true;
            self.refresh();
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
        let pid = self.project.as_ref().map(|p| p.0.clone());
        let routes = mcp_proxy::routes();
        cx.spawn(async move |this, cx| {
            let (cli, health) = cx
                .background_executor()
                .spawn(async move {
                    let health: HashMap<String, Health> = match &pid {
                        Some(pid) => routes.iter().filter(|r| r.projects.contains(pid)).map(|r| (r.name.clone(), mcp_proxy::probe(r, pid))).collect(),
                        None => HashMap::new(),
                    };
                    (claude_tools::cli_servers(cwd.as_deref()), health)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                this.cli = cli;
                this.health = health;
                this.refresh();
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
        // Routed servers stay listed even if their original was removed.
        self.routes = mcp_proxy::routes();
        for r in &self.routes {
            if !servers.iter().any(|s| s.name == r.name) {
                let target = match &r.target {
                    mcp_proxy::Target::Http { url, .. } => url.clone(),
                    mcp_proxy::Target::Stdio { command, args, .. } => std::iter::once(command.clone()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" "),
                };
                servers.push(McpServer { name: r.name.clone(), scope: McpScope::Other, repo: None, target, status: None });
            }
        }
        self.servers = servers;
        self.off = claude_tools::disabled();
        if self.open.is_some_and(|i| i >= self.servers.len()) {
            self.open = None;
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
                this.logging_in = false;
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

    fn route_of(&self, name: &str) -> Option<&Route> {
        self.routes.iter().find(|r| r.name == name)
    }

    /// Directo (Claude connects) or Vía Fragua (Claude asks Fragua, Fragua connects).
    fn set_via_fragua(&mut self, ix: usize, via: bool, cx: &mut Context<Self>) {
        let Some(s) = self.servers.get(ix).cloned() else { return };
        self.message_for = Some(s.name.clone());
        let target = if via {
            match mcp_proxy::target_for(&s) {
                Some(t) => Some(t),
                None => {
                    self.message = Some((format!("{}: Fragua no puede conectarse a este servidor (SSE o plugin)", s.name), true));
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        self.message = Some(match mcp_proxy::set_route(&s.name, target) {
            Ok(Some(r)) => (format!("{} pasa por Fragua como {}. Conéctalo en cada proyecto que lo use.", s.name, r.server_key()), false),
            Ok(None) => (format!("{} vuelve a conectarse directo desde Claude.", s.name), false),
            Err(e) => (format!("{}: {e}", s.name), true),
        });
        self.refresh();
        self.check(cx);
        cx.notify();
    }

    /// Turn a routed server on in the active project, signing in (in the browser) when it
    /// needs it. `fresh` signs in again from scratch (another account).
    fn connect(&mut self, name: String, fresh: bool, cx: &mut Context<Self>) {
        let (Some(route), Some((pid, pname))) = (self.route_of(&name).cloned(), self.project.clone()) else { return };
        self.logging_in = true;
        self.message_for = Some(name.clone());
        let shown = name.strip_prefix("claude.ai ").unwrap_or(&name).to_string();
        self.run(format!("Conectando {shown} en {pname}… (termina el login en el navegador)"), cx, move || {
            let account = mcp_proxy::account(&pid, &route.alias);
            if fresh {
                mcp_proxy::oauth::forget(&account);
            }
            if let mcp_proxy::Target::Http { url, headers } = &route.target
                && mcp_proxy::probe(&route, &pid) != Health::Ok
            {
                mcp_proxy::oauth::login(&account, url, headers)?;
            }
            mcp_proxy::set_in_project(&route.name, &pid, true)?;
            Ok(format!("{shown} conectado en {pname}. Aplica a las sesiones de Claude que abras desde ahora."))
        });
    }

    fn disconnect(&mut self, name: String, cx: &mut Context<Self>) {
        let Some((pid, pname)) = self.project.clone() else { return };
        let shown = name.strip_prefix("claude.ai ").unwrap_or(&name).to_string();
        self.message_for = Some(name.clone());
        self.message = Some(match mcp_proxy::set_in_project(&name, &pid, false) {
            Ok(()) => (format!("{shown} quitado de {pname} (y su sesión cerrada)."), false),
            Err(e) => (e.to_string(), true),
        });
        self.health.remove(&name);
        self.refresh();
        cx.notify();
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

impl McpPanel {
    /// The busy line and the message of an action started in this server's row.
    fn row_feedback(&self, mut col: gpui::Div, name: &str) -> gpui::Div {
        if self.message_for.as_deref() != Some(name) {
            return col;
        }
        if let Some(b) = &self.busy {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(SharedString::from(b.clone())))
                    .when(self.logging_in, |d| d.child(chip("mcp-cancel-row", "Cancelar", false).on_click(|_: &ClickEvent, _, _| mcp_proxy::oauth::cancel_login()))),
            );
        }
        if let Some((m, err)) = self.message.clone() {
            col = col.child(note(m, err));
        }
        col
    }

    /// "Conexión: Directo | Vía Fragua" and, when routed, this project's account.
    fn render_routing(&self, ix: usize, s: &McpServer, route: Option<&Route>, in_project: bool, health: Option<&Health>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let faint = |t: String| div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(t);
        let routable = route.is_some() || mcp_proxy::target_for(s).is_some();
        let mut col = div().flex().flex_col().gap(px(4.)).py(px(4.));
        // Where it's installed: every project or only this one.
        if matches!(s.scope, McpScope::User | McpScope::Local) {
            let global = s.scope == McpScope::User;
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).mr(px(2.)).child("Alcance"))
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
        // Direct and asking for a login: Claude Code signs it in (its /mcp menu).
        if route.is_none() && s.status.as_deref().is_some_and(|st| st.contains("auth")) && s.scope != McpScope::Account {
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
                    .child(faint("Abre Claude en /mcp: elige el servidor → Authenticate.".into())),
            );
        }
        if !routable {
            return col.child(faint("Solo directo: Fragua no puede conectarse a este servidor.".into())).into_any_element();
        }
        let via = route.is_some();
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).mr(px(2.)).child("Conexión"))
                .child(chip(("mcp-direct", ix), "Directo", !via).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if this.route_of(&this.servers[ix].name).is_some() {
                        this.set_via_fragua(ix, false, cx);
                    }
                })))
                .child(chip(("mcp-via", ix), "Vía Fragua", via).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if this.route_of(&this.servers[ix].name).is_none() {
                        this.set_via_fragua(ix, true, cx);
                    }
                }))),
        );
        let Some(r) = route else { return self.row_feedback(col, &s.name).into_any_element() };
        let Some((_, pname)) = self.project.clone() else {
            return col.child(faint("Abre un proyecto para conectarlo: cada proyecto usa su propia cuenta.".into())).into_any_element();
        };
        let http = matches!(r.target, mcp_proxy::Target::Http { .. });
        let state = match (in_project, health) {
            (false, _) => format!("En {pname}: sin conectar (sus sesiones no lo ven)"),
            (true, Some(Health::NeedsLogin)) => format!("En {pname}: la sesión venció"),
            (true, Some(Health::Error(e))) => format!("En {pname}: error — {e}"),
            (true, _) if http && mcp_proxy::oauth::has_token(&mcp_proxy::account(&self.project.as_ref().unwrap().0, &r.alias)) => format!("En {pname}: conectado con su cuenta"),
            (true, _) => format!("En {pname}: activo"),
        };
        col = col.child(faint(state));
        let name = s.name.clone();
        let mut actions = div().flex().items_center().gap(px(4.));
        let busy = self.busy.is_some();
        if !in_project || health == Some(&Health::NeedsLogin) {
            let n = name.clone();
            actions = actions.child(chip(("mcp-connect", ix), if http { "Conectar cuenta" } else { "Activar aquí" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if !busy {
                    this.connect(n.clone(), false, cx);
                }
            })));
        } else if http {
            let n = name.clone();
            actions = actions.child(chip(("mcp-reconnect", ix), "Otra cuenta", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if !busy {
                    this.connect(n.clone(), true, cx);
                }
            })));
        }
        if in_project {
            let n = name.clone();
            actions = actions.child(chip(("mcp-unlink", ix), "Quitar de este proyecto", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.disconnect(n.clone(), cx);
            })));
        }
        col = col.child(actions);
        let others = r.projects.iter().filter(|p| Some(*p) != self.project.as_ref().map(|x| &x.0)).count();
        if others > 0 {
            col = col.child(faint(format!("También conectado en {others} proyecto(s) más, cada uno con su cuenta.")));
        }
        self.row_feedback(col, &s.name).into_any_element()
    }
}

/// Asks the workspace for what the panel can't do itself.
pub enum McpPanelEvent {
    /// Open a Claude terminal in `cwd` on `/mcp`, where Claude Code signs in its own servers.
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
        let on_count = self.servers.iter().filter(|s| !self.off.contains(&s.id())).count();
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
            .child(div().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(format!("{on_count}/{}", self.servers.len())))
            .when(self.checking, |d| d.child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child("revisando…")))
            .child(icon_action("mcp-refresh", "icons/fetch.svg", "Volver a leer").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.refresh();
                this.check(cx);
                cx.notify();
            })))
            .child(icon_action("mcp-add", "icons/plus.svg", "Instalar un MCP").on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_form(window, cx))));

        let mut list = div().flex().flex_col().pb(px(10.));
        // On top, where it's seen (the list can be long); inside the form when it's open.
        if let Some((m, err)) = self.message.clone().filter(|_| self.form.is_none() && self.message_for.is_none()) {
            list = list.child(div().mx(px(12.)).my(px(3.)).child(note(m, err)));
        }
        if let Some(form) = self.render_form(cx) {
            list = list.child(form);
        }
        if self.servers.is_empty() {
            list = list.child(div().px(px(16.)).py(px(4.)).text_size(px(12.)).text_color(theme::rgb(theme::TEXT_FAINT)).child("No hay MCPs instalados. Usa + para agregar uno."));
        }
        for (ix, s) in self.servers.iter().enumerate() {
            let on = !self.off.contains(&s.id());
            let open = self.open == Some(ix);
            let route = self.route_of(&s.name).cloned();
            let pid = self.project.as_ref().map(|p| p.0.clone());
            // Routed: what matters is this project's connection, not Claude's.
            let in_project = route.as_ref().is_some_and(|r| pid.as_ref().is_some_and(|p| r.projects.contains(p)));
            let health = self.health.get(&s.name).cloned();
            let (needs_auth, failed, label): (bool, bool, &'static str) = match &route {
                Some(_) if !in_project => (false, false, "fragua · sin conectar"),
                Some(_) => match &health {
                    Some(Health::NeedsLogin) => (true, false, "fragua · requiere login"),
                    Some(Health::Error(_)) => (false, true, "fragua · error"),
                    _ => (false, false, "fragua"),
                },
                None => {
                    let needs = s.status.as_deref().is_some_and(|st| st.contains("auth"));
                    (needs, s.status.as_deref().is_some_and(|st| st.contains("Failed") || st.starts_with('✗')), if needs { "requiere login" } else { s.scope.label() })
                }
            };
            let dot = if !on || (route.is_some() && !in_project) { 0x5c6370 } else if failed { 0xe06c75 } else if needs_auth { 0xe5c07b } else { 0x98c379 };
            let removable = s.scope.removable();
            let shown = s.name.strip_prefix("claude.ai ").unwrap_or(&s.name).to_string();
            list = list.child(
                div()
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
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.5)).text_color(theme::rgb(if on { theme::TEXT } else { theme::TEXT_FAINT })).child(shown))
                    .child(div().flex_none().text_size(px(10.5)).text_color(theme::rgb(if needs_auth && on { 0xe5c07b } else { theme::TEXT_FAINT })).child(label))
                    .when(removable, |d| d.child(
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
                    ))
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
                    ),
            );
            if open {
                let mut body = div().flex().flex_col().gap(px(2.)).pl(px(29.)).pr(px(12.)).pb(px(6.));
                body = body.child(div().text_size(px(11.)).font_family(theme::MONO_FONT).text_color(theme::rgb(theme::TEXT_MUTED)).child(s.target.clone()));
                if let Some(st) = &s.status {
                    body = body.child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(st.clone()));
                }
                if s.scope == McpScope::Account && route.is_none() {
                    body = body.child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child("Conector de claude.ai: se conecta o quita en claude.ai → Settings → Connectors."));
                }
                body = body.child(self.render_routing(ix, s, route.as_ref(), in_project, health.as_ref(), cx));
                if let Some(r) = &s.repo {
                    body = body.child(div().text_size(px(10.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(r.display().to_string()));
                }
                let prefix = match &route {
                    Some(r) => format!("mcp__{}__*", r.server_key()),
                    None => format!("{}__*", claude_tools::mcp_prefix(&s.name)),
                };
                body = body.child(div().text_size(px(10.5)).font_family(theme::MONO_FONT).text_color(theme::rgb(theme::TEXT_FAINT)).child(prefix));
                list = list.child(body);
            }
        }
        if let Some(b) = self.busy.as_ref().filter(|_| self.message_for.is_none()) {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(4.))
                    .child(div().flex_1().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_MUTED)).child(SharedString::from(b.clone())))
                    .when(self.logging_in, |d| d.child(chip("mcp-cancel-login", "Cancelar", false).on_click(|_: &ClickEvent, _, _| mcp_proxy::oauth::cancel_login()))),
            );
        }
        div().flex().flex_col().child(header).child(list)
    }
}
