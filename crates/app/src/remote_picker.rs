//! "Conectar a host…" (like VS Code's Remote-SSH): pick a host from `~/.ssh/config`, the saved
//! servers or a typed `user@host[:port]`, give a password if the server asks for one, then
//! browse the server's folders and open one as a remote project. One palette-style box; each
//! step reuses the same text input.

use std::sync::Arc;

use gpui::{App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Render, SharedString, Subscription, Task, Window, actions, div, prelude::*, px};
use ssh_remote::RemoteEntry;
use ssh_remote::connection::{ConnectError, Connection};
use workspace_state::{RemoteRoot, SshServer};

use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;

actions!(remote_picker, [SelectNext, SelectPrevious]);

pub fn bind_keys(cx: &mut App) {
    let c = Some("RemotePicker");
    cx.bind_keys([KeyBinding::new(&crate::win_keys("down", false), SelectNext, c), KeyBinding::new(&crate::win_keys("up", false), SelectPrevious, c)]);
}

pub enum RemotePickerEvent {
    /// Open the folder as a project; `new_window`: in a window of its own.
    Open { root: RemoteRoot, new_window: bool },
    /// "Agregar nuevo host SSH…": the server form of the Servers panel.
    AddHost,
    /// "Configurar hosts SSH…": open ~/.ssh/config in a tab.
    ConfigureHosts,
    /// [`RemotePicker::reconnect`]: the connection is open again.
    Connected,
    Dismiss,
}

#[derive(Clone)]
enum HostItem {
    Server { server: SshServer, detail: String },
    Add,
    Configure,
}

enum Stage {
    Hosts,
    Connecting(SshServer),
    Password { server: SshServer, error: Option<String> },
    Folder { server: SshServer, conn: Arc<Connection>, dir: String, entries: Vec<RemoteEntry>, loading: bool, error: Option<String> },
}

pub struct RemotePicker {
    input: Entity<TextInput>,
    stage: Stage,
    /// Hosts from ~/.ssh/config and saved servers (deduplicated by destination).
    hosts: Vec<(SshServer, String)>,
    selected: usize,
    error: Option<String>,
    /// Only log in again (a restored remote project, an ssh waiting for the password): no
    /// folder browsing afterwards.
    reconnect: bool,
    /// [`reconnect`](Self::reconnect) succeeded (else closing the box tells waiting ssh
    /// processes to give up).
    connected: bool,
    _task: Option<Task<()>>,
    _sub: Subscription,
}

impl EventEmitter<RemotePickerEvent> for RemotePicker {}

impl Focusable for RemotePicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl RemotePicker {
    pub fn new(saved: Vec<SshServer>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("Selecciona un host SSH o escribe usuario@host", cx));
        let sub = cx.subscribe_in(&input, window, |this, _, e, window, cx| match e {
            TextInputEvent::Changed => this.changed(cx),
            TextInputEvent::Submit { shift } => this.submit(*shift, window, cx),
            TextInputEvent::Cancel => cx.emit(RemotePickerEvent::Dismiss),
        });
        window.focus(&input.focus_handle(cx));
        let mut hosts: Vec<(SshServer, String)> = ssh_remote::ssh_config::hosts().into_iter().map(|h| (h.server(), h.detail())).collect();
        for s in saved {
            if !hosts.iter().any(|(h, _)| h.destination() == s.destination() && h.port_or_default() == s.port_or_default()) {
                let detail = format!("{}:{}", s.destination(), s.port_or_default());
                hosts.push((s, detail));
            }
        }
        Self { input, stage: Stage::Hosts, hosts, selected: 0, error: None, reconnect: false, connected: false, _task: None, _sub: sub }
    }

    /// Ask for `server`'s password and connect (a remote project restored at startup whose
    /// server wants one); emits [`RemotePickerEvent::Connected`].
    pub fn reconnect(server: SshServer, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(Vec::new(), window, cx);
        this.reconnect = true;
        this.stage = Stage::Password { server, error: None };
        this.set_input("", "Contraseña", true, cx);
        this
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).content.clone()
    }

    fn host_items(&self, cx: &App) -> Vec<HostItem> {
        let raw = self.query(cx);
        let q = raw.to_lowercase();
        let mut v: Vec<HostItem> = self
            .hosts
            .iter()
            .filter(|(s, d)| q.is_empty() || s.name.to_lowercase().contains(&q) || d.to_lowercase().contains(&q))
            .map(|(s, d)| HostItem::Server { server: s.clone(), detail: d.clone() })
            .collect();
        // The typed destination as written: user names are case-sensitive.
        if let Some(typed) = ssh_remote::ssh_config::parse_destination(raw.trim()).filter(|t| !self.hosts.iter().any(|(s, _)| s.name.eq_ignore_ascii_case(&t.name)))
            && q.contains('@')
        {
            v.insert(0, HostItem::Server { detail: format!("puerto {}", typed.port_or_default()), server: typed });
        }
        v.push(HostItem::Add);
        v.push(HostItem::Configure);
        v
    }

    /// Folders shown in the browser: `..` first, then the folders whose name starts with what
    /// is typed after the last `/`.
    fn folder_items(&self, cx: &App) -> Vec<String> {
        let Stage::Folder { dir, entries, .. } = &self.stage else { return Vec::new() };
        let text = self.query(cx);
        let filter = text.rsplit('/').next().unwrap_or_default().to_lowercase();
        let mut v = Vec::new();
        if dir != "/" && filter.is_empty() {
            v.push("..".to_string());
        }
        v.extend(entries.iter().filter(|e| e.is_dir && e.name.to_lowercase().starts_with(&filter)).map(|e| e.name.clone()));
        v
    }

    fn count(&self, cx: &App) -> usize {
        match self.stage {
            Stage::Hosts => self.host_items(cx).len(),
            Stage::Folder { .. } => self.folder_items(cx).len(),
            _ => 0,
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.selected = 0;
        // Typing a full path ending in "/" goes there.
        if let Stage::Folder { dir, .. } = &self.stage {
            let text = self.query(cx);
            if text.starts_with('/') && text.ends_with('/') && text.trim_end_matches('/') != dir.trim_end_matches('/') {
                let target = if text == "/" { "/".to_string() } else { text.trim_end_matches('/').to_string() };
                self.load(target, cx);
            }
        }
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.count(cx) as isize;
        if n > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    fn submit(&mut self, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        match &self.stage {
            Stage::Hosts => {
                if let Some(item) = self.host_items(cx).get(self.selected).cloned() {
                    self.pick_host(item, window, cx);
                }
            }
            Stage::Password { server, .. } => {
                let (server, pw) = (server.clone(), self.query(cx));
                if !pw.is_empty() {
                    self.connect(server, Some(pw), cx);
                }
            }
            Stage::Folder { .. } if shift => self.accept(false, cx),
            Stage::Folder { .. } => {
                if let Some(name) = self.folder_items(cx).get(self.selected).cloned() {
                    self.enter(&name, cx);
                } else {
                    self.accept(false, cx);
                }
            }
            Stage::Connecting(_) => {}
        }
    }

    fn pick_host(&mut self, item: HostItem, _window: &mut Window, cx: &mut Context<Self>) {
        match item {
            HostItem::Server { server, .. } => self.connect(server, None, cx),
            HostItem::Add => cx.emit(RemotePickerEvent::AddHost),
            HostItem::Configure => cx.emit(RemotePickerEvent::ConfigureHosts),
        }
    }

    fn set_input(&mut self, text: &str, placeholder: &str, masked: bool, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| {
            i.set_masked(masked, cx);
            i.set_placeholder(placeholder.to_string(), cx);
            i.set_text(text, cx);
            i.move_end(cx);
        });
    }

    fn connect(&mut self, server: SshServer, password: Option<String>, cx: &mut Context<Self>) {
        self.stage = Stage::Connecting(server.clone());
        self.error = None;
        self.set_input("", "", false, cx);
        let s = server.clone();
        let sent = password.is_some();
        self._task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = crate::remote_project::connect(&s, password)?;
                    let start = if s.start_dir.is_empty() { conn.home().map_err(|e| ConnectError::Other(e.to_string()))? } else { s.start_dir.clone() };
                    Ok::<_, ConnectError>((conn, start))
                })
                .await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(_) if this.reconnect => {
                    this.connected = true;
                    cx.emit(RemotePickerEvent::Connected);
                }
                Ok((conn, start)) => {
                    this.stage = Stage::Folder { server, conn, dir: String::new(), entries: Vec::new(), loading: true, error: None };
                    this.load(start, cx);
                }
                Err(ConnectError::NeedsPassword(msg)) => {
                    let wrong = sent && msg.contains("Permission denied");
                    this.stage = Stage::Password { server, error: wrong.then(|| "Contraseña incorrecta.".to_string()) };
                    this.set_input("", "Contraseña", true, cx);
                    cx.notify();
                }
                // Only logging in again: stay on the password box with the reason.
                Err(ConnectError::Other(msg)) if this.reconnect => {
                    this.stage = Stage::Password { server, error: Some(format!("No se pudo conectar: {msg}")) };
                    this.set_input("", "Contraseña", true, cx);
                    cx.notify();
                }
                Err(ConnectError::Other(msg)) => {
                    this.stage = Stage::Hosts;
                    this.error = Some(format!("No se pudo conectar a {}: {msg}", server.name));
                    this.set_input("", "Selecciona un host SSH o escribe usuario@host", false, cx);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// List `dir` and show it (the input becomes `dir/`).
    fn load(&mut self, dir: String, cx: &mut Context<Self>) {
        let Stage::Folder { conn, .. } = &self.stage else { return };
        let conn = conn.clone();
        if let Stage::Folder { loading, error, .. } = &mut self.stage {
            *loading = true;
            *error = None;
        }
        let d = dir.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { conn.list(&d) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Stage::Folder { dir: cur, entries, loading, error, .. } = &mut this.stage {
                    *loading = false;
                    match res {
                        Ok(list) => {
                            *cur = dir.clone();
                            *entries = list;
                        }
                        Err(e) => *error = Some(format!("{e}")),
                    }
                    let shown = if cur == "/" { "/".to_string() } else { format!("{cur}/") };
                    this.selected = 0;
                    this.set_input(&shown, "/ruta/de/la/carpeta", false, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn enter(&mut self, name: &str, cx: &mut Context<Self>) {
        let Stage::Folder { dir, .. } = &self.stage else { return };
        let target = if name == ".." { ssh_remote::parent_remote(dir) } else { ssh_remote::join_remote(dir, name) };
        self.load(target, cx);
    }

    fn accept(&mut self, new_window: bool, cx: &mut Context<Self>) {
        if let Stage::Folder { server, dir, loading: false, error: None, .. } = &self.stage {
            cx.emit(RemotePickerEvent::Open { root: RemoteRoot { server: server.clone(), path: dir.clone() }, new_window });
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.stage = Stage::Hosts;
        self.error = None;
        self._task = None;
        self.set_input("", "Selecciona un host SSH o escribe usuario@host", false, cx);
        cx.notify();
    }
}

fn row(id: impl Into<gpui::ElementId>, selected: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .px(px(12.))
        .mx(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .when(selected, |d| d.bg(theme::rgb(theme::SELECTED)))
        .hover(|s| s.bg(theme::rgb(theme::HOVER)))
}

fn note(text: impl Into<SharedString>, color: u32) -> gpui::Div {
    div().px(px(16.)).py(px(8.)).text_size(px(12.)).text_color(theme::rgb(color)).child(text.into())
}

impl Render for RemotePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title: SharedString = match &self.stage {
            Stage::Hosts => "Conectar a host SSH".into(),
            Stage::Connecting(s) => format!("Conectando a {}…", s.name).into(),
            Stage::Password { server, .. } => format!("Contraseña de {}", server.destination()).into(),
            Stage::Folder { server, .. } => format!("Abrir carpeta · {}", server.name).into(),
        };
        let in_folder = matches!(self.stage, Stage::Folder { .. });
        let mut list = div().id("remote-picker-list").flex().flex_col().pb(px(6.)).max_h(px(360.)).overflow_y_scroll();
        match &self.stage {
            Stage::Hosts => {
                for (i, item) in self.host_items(cx).into_iter().enumerate() {
                    let (label, detail, icon) = match &item {
                        HostItem::Server { server, detail } => (server.name.clone(), detail.clone(), "icons/server.svg"),
                        HostItem::Add => ("Agregar nuevo host SSH…".into(), String::new(), "icons/plus.svg"),
                        HostItem::Configure => ("Configurar hosts SSH…".into(), "~/.ssh/config".into(), "icons/gear.svg"),
                    };
                    list = list.child(
                        row(("host", i), i == self.selected)
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| this.pick_host(item.clone(), w, cx)))
                            .child(gpui::svg().path(icon).size(px(13.)).flex_none().text_color(theme::rgb(theme::TEXT_MUTED)))
                            .child(div().flex_none().text_color(theme::rgb(theme::TEXT)).child(label))
                            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.)).text_color(theme::rgb(theme::TEXT_FAINT)).child(detail)),
                    );
                }
            }
            Stage::Connecting(_) => list = list.child(note("Abriendo conexión SSH…", theme::TEXT_MUTED)),
            Stage::Password { error, .. } => {
                list = list.child(note(if cfg!(windows) { "Escribe la contraseña y pulsa Enter. Se guarda cifrada en el Administrador de credenciales de Windows." } else { "Escribe la contraseña y pulsa Enter. Fragua no la guarda." }, theme::TEXT_MUTED));
                if let Some(e) = error {
                    list = list.child(note(e.clone(), theme::TEXT_FAINT));
                }
            }
            Stage::Folder { loading, error, .. } => {
                if let Some(e) = error {
                    list = list.child(note(e.clone(), 0xe06c75));
                }
                if *loading {
                    list = list.child(note("Cargando…", theme::TEXT_FAINT));
                }
                let items = self.folder_items(cx);
                if items.is_empty() && !*loading && error.is_none() {
                    list = list.child(note("Sin subcarpetas. Aceptar abre esta carpeta.", theme::TEXT_FAINT));
                }
                for (i, name) in items.into_iter().enumerate() {
                    let n = name.clone();
                    list = list.child(
                        row(("dir", i), i == self.selected)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.enter(&n, cx)))
                            .child(gpui::svg().path(if name == ".." { "icons/chevron-up.svg" } else { "icons/folder.svg" }).size(px(14.)).flex_none().text_color(theme::rgb(theme::TEXT_MUTED)))
                            .child(div().text_color(theme::rgb(theme::TEXT)).child(name)),
                    );
                }
            }
        }
        div()
            .key_context("RemotePicker")
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_selection(-1, cx)))
            .w(px(640.))
            .flex()
            .flex_col()
            .bg(theme::rgb(theme::SIDEBAR_BG))
            .border_1()
            .border_color(theme::rgb(theme::BORDER))
            .rounded(px(10.))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(14.))
                    .pt(px(10.))
                    .text_size(px(12.))
                    .text_color(theme::rgb(theme::TEXT_MUTED))
                    .child(title)
                    .when(!matches!(self.stage, Stage::Hosts) && !self.reconnect, |d| {
                        d.child(div().id("remote-back").cursor_pointer().text_color(theme::rgb(theme::TEXT_FAINT)).hover(|s| s.text_color(theme::rgb(theme::TEXT))).child("← Hosts").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.back(cx))))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .m(px(8.))
                    .child(div().flex_1().min_w_0().px(px(12.)).h(px(32.)).flex().items_center().rounded(px(6.)).border_1().border_color(theme::rgb(theme::ACCENT)).bg(theme::rgb(theme::EDITOR_BG)).child(self.input.clone()))
                    .when(in_folder, |d| {
                        d.child(
                            div()
                                .id("remote-accept")
                                .px(px(14.))
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .bg(theme::rgb(theme::ACCENT))
                                .text_color(gpui::white())
                                .text_size(px(12.5))
                                .hover(|s| s.opacity(0.85))
                                .child("Aceptar")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.accept(false, cx))),
                        )
                        .child(
                            div()
                                .id("remote-accept-window")
                                .px(px(12.))
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .border_1()
                                .border_color(theme::rgb(theme::BORDER))
                                .text_color(theme::rgb(theme::TEXT_MUTED))
                                .text_size(px(12.5))
                                .hover(|s| s.bg(theme::rgb(theme::HOVER)))
                                .child("Ventana nueva")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.accept(true, cx))),
                        )
                    }),
            )
            .when_some(self.error.clone(), |d, e| d.child(note(e, 0xe06c75)))
            .child(list)
            .when(in_folder, |d| d.child(note("Enter entra a la carpeta · Shift+Enter o Aceptar la abre", theme::TEXT_FAINT)))
    }
}

impl Drop for RemotePicker {
    fn drop(&mut self) {
        // Closed without logging in (Escape, a click outside, the shortcut): ssh processes
        // waiting for this password stop waiting.
        if self.reconnect
            && !self.connected
            && let Stage::Password { server, .. } | Stage::Connecting(server) = &self.stage
        {
            crate::remote_project::declined(server);
        }
    }
}
