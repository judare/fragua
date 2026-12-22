//! A browser tab: toolbar (back / forward / reload, address bar with history suggestions, find
//! in page, open in the system browser, full size) over the native page (`webview::slot`).
//!
//! The native view is created when the tab first needs it (shown, or a link / popup opened in
//! it): tabs restored at launch cost nothing until opened. Dropping the tab drops the view, which
//! ends the page's web process.

use std::path::PathBuf;
use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, MouseButton, Render, SharedString,
    Subscription, Task, Window, actions, div, prelude::*, px, relative,
};

use super::history::{self, Visit};
use super::webview::{DownloadState, WebEvent, WebView};
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;

actions!(
    browser,
    [FocusAddress, Reload, GoBack, GoForward, NewTab, ToggleFullSize, ZoomIn, ZoomOut, ZoomReset, SuggestUp, SuggestDown, CloseFind, SelectWordLeft, SelectWordRight, SelectLineStart, SelectLineEnd, SelectParagraphUp, SelectParagraphDown, SelectDocStart, SelectDocEnd]
);

pub fn bind_keys(cx: &mut App) {
    use crate::editor_view as e;
    use crate::workspace as w;
    let c = Some("Browser");
    cx.bind_keys([
        crate::kb("cmd-l", FocusAddress, c),
        crate::kb("cmd-r", Reload, c),
        crate::kb("cmd-[", GoBack, c),
        crate::kb("cmd-]", GoForward, c),
        crate::kb("cmd-left", GoBack, c),
        crate::kb("cmd-right", GoForward, c),
        crate::kb("cmd-t", NewTab, c),
        crate::kb("cmd-shift-enter", ToggleFullSize, c),
        // GPUI sees arrow combos first (key equivalents); hand them to the page as native commands.
        crate::kb("alt-shift-left", SelectWordLeft, c),
        crate::kb("alt-shift-right", SelectWordRight, c),
        crate::kb("cmd-shift-left", SelectLineStart, c),
        crate::kb("cmd-shift-right", SelectLineEnd, c),
        crate::kb("alt-shift-up", SelectParagraphUp, c),
        crate::kb("alt-shift-down", SelectParagraphDown, c),
        crate::kb("cmd-shift-up", SelectDocStart, c),
        crate::kb("cmd-shift-down", SelectDocEnd, c),
        crate::kb("cmd-=", ZoomIn, c),
        crate::kb("cmd-+", ZoomIn, c),
        crate::kb("cmd--", ZoomOut, c),
        crate::kb("cmd-0", ZoomReset, c),
        crate::kb("cmd-f", e::Find, c),
        crate::kb("cmd-c", e::Copy, c),
        crate::kb("cmd-x", e::Cut, c),
        crate::kb("cmd-v", e::Paste, c),
        crate::kb("cmd-a", e::SelectAll, c),
        crate::kb("cmd-z", e::Undo, c),
        crate::kb("cmd-shift-z", e::Redo, c),
        crate::kb("cmd-w", w::CloseEditor, c),
        crate::kb("cmd-shift-]", w::NextEditor, c),
        crate::kb("cmd-shift-[", w::PreviousEditor, c),
        crate::kb("ctrl-tab", w::NextEditor, c),
        crate::kb("ctrl-shift-tab", w::PreviousEditor, c),
        crate::kb("up", SuggestUp, Some("BrowserAddress")),
        crate::kb("down", SuggestDown, Some("BrowserAddress")),
        crate::kb("escape", CloseFind, Some("BrowserFind")),
    ]);
}

pub enum BrowserEvent {
    /// Title, icon or URL changed (the tab bar repaints, the workspace saves).
    Changed,
    /// Open `url` (or a popup's view) in another tab.
    OpenTab { url: String, popup: Option<u64>, background: bool },
    /// ⌘T: an empty tab.
    NewTab,
    /// The text selected in the page changed (Claude Code gets it as context).
    SelectionChanged,
    /// The page closed itself.
    Close,
    ToggleFullSize,
}

const SUGGESTIONS: usize = 7;

pub struct BrowserPage {
    pub focus: FocusHandle,
    web: Option<Rc<WebView>>,
    /// URL to load once the view exists (restored / background tabs).
    initial: Option<String>,
    address: Entity<TextInput>,
    /// The address bar holds what the user typed (page updates don't overwrite it).
    editing: bool,
    /// Programmatic `set_text` in progress (its `Changed` isn't typing).
    syncing: bool,
    url: String,
    title: String,
    loading: bool,
    progress: f64,
    back: bool,
    forward: bool,
    error: Option<String>,
    /// The website blocker refused the page (its URL).
    blocked: Option<String>,
    icon: Option<PathBuf>,
    icon_host: String,
    /// Text selected in the page.
    selection: String,
    suggestions: Vec<Visit>,
    selected: Option<usize>,
    find: Option<(Entity<TextInput>, Subscription)>,
    download: Option<(String, PathBuf, DownloadState)>,
    /// Workspace's full-size layout is on (button state).
    pub full: bool,
    /// The page asked for GPUI's focus (applied in `render`, which has the window).
    focus_pending: bool,
    /// Last username typed in a login form (host, username, when): a two-step login asks for the
    /// password on another page. In memory only, for a few minutes.
    login_user: Option<(String, String, std::time::Instant)>,
    _events: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<BrowserEvent> for BrowserPage {}

/// How long a typed username waits for the password step of its login.
const LOGIN_USER_TTL: std::time::Duration = std::time::Duration::from_secs(300);

impl BrowserPage {
    /// A tab for `url` (None: empty, address bar focused by the caller). `popup`: the view a page
    /// opened. `eager`: create the view and start loading now (else when first shown).
    pub fn new(url: Option<String>, popup: Option<u64>, eager: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| TextInput::new("Busca o escribe una dirección", cx));
        let focus = cx.focus_handle();
        let subs = vec![
            cx.subscribe_in(&address, window, Self::on_address),
            // Fragua's focus went elsewhere (terminal, another tab…): the page gives the keyboard back.
            cx.on_focus_out(&focus, window, |this, _, _, _| {
                if let Some(w) = &this.web {
                    w.release_keyboard();
                }
            }),
        ];
        let mut this = Self {
            focus,
            web: None,
            initial: url.clone(),
            address,
            editing: false,
            syncing: false,
            url: url.clone().unwrap_or_default(),
            title: String::new(),
            loading: false,
            progress: 0.,
            back: false,
            forward: false,
            error: None,
            blocked: None,
            icon: url.as_deref().and_then(|u| super::favicon::cached(super::host(u))),
            icon_host: url.as_deref().map(|u| super::host(u).to_string()).unwrap_or_default(),
            suggestions: Vec::new(),
            selected: None,
            selection: String::new(),
            find: None,
            download: None,
            full: false,
            focus_pending: false,
            login_user: None,
            _events: None,
            _subs: subs,
        };
        this.set_address(&this.url.clone(), cx);
        if let Some(key) = popup {
            if let Some((web, rx)) = WebView::take_popup(key) {
                this.attach(web, rx, cx);
            }
        } else if eager {
            this.ensure_web(cx);
        }
        this
    }

    fn attach(&mut self, web: Rc<WebView>, mut rx: UnboundedReceiver<WebEvent>, cx: &mut Context<Self>) {
        self._events = Some(cx.spawn(async move |this, cx| {
            while let Some(e) = rx.next().await {
                if this.update(cx, |p, cx| p.on_web(e, cx)).is_err() {
                    break;
                }
            }
        }));
        self.web = Some(web);
    }

    /// Text selected in the page (empty: none).
    pub fn selection(&self) -> &str {
        &self.selection
    }

    /// The native view, if it exists yet.
    pub fn web(&self) -> Option<Rc<WebView>> {
        self.web.clone()
    }

    pub fn is_loading(&self) -> bool {
        self.loading || self.web.as_ref().is_some_and(|w| w.is_loading())
    }

    /// The tab was closed: the page and its web process go now (not when the last handle to
    /// this entity does).
    pub fn shut(&mut self) {
        self._events = None;
        if let Some(w) = self.web.take() {
            w.close();
        }
    }

    /// The native view, created (and its URL loaded) on first use.
    pub fn ensure_web(&mut self, cx: &mut Context<Self>) -> Rc<WebView> {
        if let Some(w) = &self.web {
            return w.clone();
        }
        let (web, rx) = WebView::new();
        self.attach(web.clone(), rx, cx);
        if let Some(u) = self.initial.take() {
            web.load(&u);
        }
        web
    }

    /// Title for the tab.
    pub fn tab_title(&self) -> SharedString {
        if !self.title.trim().is_empty() {
            self.title.clone().into()
        } else if !self.url.is_empty() {
            super::display_url(&self.url).into()
        } else {
            "Nueva pestaña".into()
        }
    }

    pub fn icon(&self) -> Option<PathBuf> {
        self.icon.clone()
    }

    /// The page's address (to restore the tab), if it has one.
    pub fn current_url(&self) -> Option<String> {
        let u = self.web.as_ref().map(|w| w.url()).filter(|u| !u.is_empty()).or_else(|| self.initial.clone()).or_else(|| Some(self.url.clone()))?;
        (u.starts_with("http://") || u.starts_with("https://") || u.starts_with("file://")).then_some(u)
    }

    pub fn navigate(&mut self, url: &str, cx: &mut Context<Self>) {
        self.error = None;
        self.blocked = None;
        if crate::brave_guard::blocks_url(url) {
            self.blocked = Some(url.to_string());
            self.url = url.to_string();
            self.set_address(url, cx);
            cx.notify();
            return;
        }
        self.editing = false;
        self.suggestions.clear();
        self.url = url.to_string();
        self.set_address(url, cx);
        let web = self.ensure_web(cx);
        web.load(url);
        web.focus();
        self.refresh_icon(cx);
        cx.emit(BrowserEvent::Changed);
        cx.notify();
    }

    /// Put the cursor in the address bar (new tab, ⌘L).
    pub fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(w) = &self.web {
            w.release_keyboard();
        }
        self.address.update(cx, |a, cx| a.select_all_text(cx));
        window.focus(&self.address.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn set_address(&mut self, text: &str, cx: &mut Context<Self>) {
        self.syncing = true;
        self.address.update(cx, |a, cx| {
            a.set_text(text, cx);
            a.move_end(cx);
        });
        self.syncing = false;
    }

    fn on_address(&mut self, _: &Entity<TextInput>, e: &TextInputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            TextInputEvent::Changed if !self.syncing => {
                self.editing = true;
                let q = self.address.read(cx).content.clone();
                self.suggestions = history::suggest(&q, SUGGESTIONS);
                self.selected = None;
                cx.notify();
            }
            TextInputEvent::Changed => {}
            TextInputEvent::Submit { .. } => {
                let target = match self.selected.and_then(|i| self.suggestions.get(i)) {
                    Some(v) => Some(v.url.clone()),
                    None => super::resolve_input(&self.address.read(cx).content),
                };
                if let Some(url) = target {
                    self.navigate(&url, cx);
                    window.focus(&self.focus);
                }
            }
            TextInputEvent::Cancel => {
                self.editing = false;
                self.suggestions.clear();
                let url = self.url.clone();
                self.set_address(&url, cx);
                if let Some(w) = &self.web {
                    window.focus(&self.focus);
                    w.focus();
                }
                cx.notify();
            }
        }
    }

    fn on_web(&mut self, e: WebEvent, cx: &mut Context<Self>) {
        let Some(web) = self.web.clone() else { return };
        match e {
            WebEvent::State => {
                web.take_state();
                let (url, title) = (web.url(), web.title());
                let changed = url != self.url || title != self.title;
                self.loading = web.is_loading();
                self.progress = web.progress();
                self.back = web.can_go_back();
                self.forward = web.can_go_forward();
                if url != self.url && !url.is_empty() {
                    self.url = url.clone();
                    if !self.editing {
                        self.set_address(&url, cx);
                    }
                    self.refresh_icon(cx);
                }
                if title != self.title {
                    self.title = title.clone();
                    if !self.loading {
                        history::record(&self.url, &title);
                    }
                }
                if changed {
                    cx.emit(BrowserEvent::Changed);
                }
            }
            WebEvent::Started => {
                // The page is going elsewhere: no suggestions, and no fill still waiting for Touch ID.
                crate::plugins::passwords::popup::on_web_navigation(web.id, cx);
                self.error = None;
                self.blocked = None;
                if !self.selection.is_empty() {
                    self.selection.clear();
                    cx.emit(BrowserEvent::SelectionChanged);
                }
            }
            WebEvent::Selection(text) => {
                if text != self.selection {
                    self.selection = text;
                    cx.emit(BrowserEvent::SelectionChanged);
                }
            }
            WebEvent::Finished => {
                history::record(&web.url(), &web.title());
                if let Some(js) = crate::brave_guard::page_guard_js() {
                    web.eval(&js);
                }
            }
            WebEvent::Blocked(url) => {
                self.blocked = Some(url);
                self.loading = false;
            }
            WebEvent::Focused => {
                self.focus_pending = true;
                if self.editing || !self.suggestions.is_empty() {
                    self.editing = false;
                    self.suggestions.clear();
                    let url = self.url.clone();
                    self.set_address(&url, cx);
                }
            }
            WebEvent::Icons { origin, links } => {
                let host = super::host(&self.url).to_string();
                if host.is_empty() || super::favicon::cached(&host).is_some() {
                    return;
                }
                let candidates = super::favicon::rank(links);
                cx.spawn(async move |this, cx| {
                    let h = host.clone();
                    let got = cx.background_executor().spawn(async move { super::favicon::fetch(&h, &origin, &candidates) }).await;
                    let _ = this.update(cx, |p, cx| {
                        if got.is_some() && super::host(&p.url) == host {
                            p.icon = got;
                            cx.emit(BrowserEvent::Changed);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            WebEvent::NewTab { url, popup, background } => cx.emit(BrowserEvent::OpenTab { url, popup, background }),
            WebEvent::Close => cx.emit(BrowserEvent::Close),
            WebEvent::Failed(msg) => {
                self.error = Some(msg);
                self.loading = false;
            }
            WebEvent::Crashed => web.reload(),
            WebEvent::Login(c) => self.offer_save(c, cx),
            WebEvent::LoginUser { host, user } => self.login_user = Some((host, user, std::time::Instant::now())),
            WebEvent::LoginField(field) => Self::suggest_logins(&web, field, cx),
            WebEvent::Download { name, path, state } => {
                if state == DownloadState::Done {
                    crate::notify::notify(crate::notify::Source::Plain, "Descarga completa", "", &name);
                }
                self.download = Some((name, path, state));
            }
        }
        cx.notify();
    }

    /// A login field got focus in the page: the password manager's accounts for this site
    /// under it (picking one fills the form after Touch ID). `None` closes them.
    fn suggest_logins(web: &Rc<WebView>, field: Option<(String, (f64, f64, f64, f64))>, cx: &mut App) {
        use crate::plugins::passwords::popup::{WebField, on_web_focus};
        use crate::plugins::{PASSWORDS, setting};
        let field = field.filter(|_| setting(PASSWORDS, "auto_suggest")).and_then(|(host, rect)| {
            let frame = web.screen_rect(rect)?;
            let weak = Rc::downgrade(web);
            // Only into the page the account was picked for: not after it navigated, and not on
            // another host (checked again in the page).
            let (nav, expected) = (web.nav_count(), host.clone());
            let fill = move |u: &str, p: &str| {
                if let Some(w) = weak.upgrade()
                    && w.nav_count() == nav
                {
                    w.focus();
                    w.fill_login(&expected, u, p);
                }
            };
            Some(WebField { view: web.id, host, frame, fill: Rc::new(fill) })
        });
        on_web_focus(web.id, field, cx);
    }

    /// A login was sent: once it went through (its password field is gone: the page moved on,
    /// or the form went away), the password manager offers to save or update it.
    fn offer_save(&mut self, mut c: crate::plugins::passwords::browser::Capture, cx: &mut Context<Self>) {
        use crate::plugins::passwords::vault::registrable;
        use crate::plugins::{PASSWORDS, setting};
        if !setting(PASSWORDS, "offer_save") {
            return;
        }
        if c.username.is_empty()
            && let Some((host, user, at)) = &self.login_user
            && at.elapsed() < LOGIN_USER_TTL
            && registrable(host) == registrable(&c.host)
        {
            c.username = user.clone();
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
            let (tx, rx) = futures::channel::oneshot::channel();
            let sent = this.update(cx, |p, _| {
                let Some(web) = &p.web else { return false };
                web.login_still_there(move |still| {
                    let _ = tx.send(still);
                });
                true
            });
            if !matches!(sent, Ok(true)) {
                return;
            }
            // No answer means the page is changing: the login went through.
            if let Ok(true) = rx.await {
                return;
            }
            let _ = cx.update(|cx| crate::plugins::passwords::popup::on_capture(c, cx));
        })
        .detach();
    }

    /// Tab icon for the current host: the saved one, or none until the page sends its links.
    fn refresh_icon(&mut self, cx: &mut Context<Self>) {
        let host = super::host(&self.url).to_string();
        if host != self.icon_host {
            self.icon = super::favicon::cached(&host);
            self.icon_host = host;
            cx.emit(BrowserEvent::Changed);
        }
    }

    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        let n = self.suggestions.len();
        if n == 0 {
            return;
        }
        self.selected = match (self.selected, down) {
            (None, true) => Some(0),
            (None, false) => Some(n - 1),
            (Some(i), true) => (i + 1 < n).then_some(i + 1),
            (Some(i), false) => i.checked_sub(1),
        };
        cx.notify();
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(w) = &self.web {
            w.release_keyboard();
        }
        if self.find.is_none() {
            let input = cx.new(|cx| TextInput::new("Buscar en la página", cx));
            let sub = cx.subscribe_in(&input, window, |this, input, e, window, cx| match e {
                TextInputEvent::Submit { shift } => {
                    let q = input.read(cx).content.clone();
                    if let (Some(w), false) = (&this.web, q.is_empty()) {
                        let q = serde_json::to_string(&q).unwrap_or_default();
                        w.eval(&format!("window.find({q},false,{shift},true,false,true,false)"));
                    }
                }
                TextInputEvent::Cancel => this.close_find(window, cx),
                TextInputEvent::Changed => {}
            });
            self.find = Some((input, sub));
        }
        if let Some((input, _)) = &self.find {
            input.update(cx, |i, cx| i.select_all_text(cx));
            window.focus(&input.read(cx).focus_handle(cx));
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            if let Some(w) = &self.web {
                w.eval("window.getSelection&&window.getSelection().removeAllRanges()");
                window.focus(&self.focus);
                w.focus();
            }
            cx.notify();
        }
    }

    fn zoom_by(&mut self, f: Option<f64>) {
        if let Some(w) = &self.web {
            w.set_zoom(f.map_or(1., |f| (w.zoom() * f * 10.).round() / 10.));
        }
    }

    fn open_externally(&mut self, cx: &mut Context<Self>) {
        if let Some(u) = self.current_url() {
            cx.open_url(&u);
        }
    }

    fn render_toolbar(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let btn = |id: &'static str, icon: &'static str, enabled: bool| {
            div()
                .id(id)
                .flex_none()
                .size(px(26.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(theme::rgb(theme::HOVER))))
                .child(gpui::svg().path(icon).size(px(14.)).text_color(theme::rgb(if enabled { theme::TEXT_MUTED } else { theme::TEXT_FAINT })))
        };
        let has_web = self.web.is_some();
        let address_focused = self.address.read(cx).focus_handle(cx).is_focused(window);
        let download = self.download.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(38.))
            .px(px(8.))
            .bg(theme::rgb(theme::TABBAR_BG))
            .border_b_1()
            .border_color(theme::rgb(theme::BORDER))
            .child(btn("browser-back", "icons/arrow-left.svg", self.back).on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                if let Some(w) = &this.web {
                    w.go_back();
                }
            })))
            .child(btn("browser-forward", "icons/arrow-right.svg", self.forward).on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                if let Some(w) = &this.web {
                    w.go_forward();
                }
            })))
            .child(
                btn("browser-reload", if self.loading { "icons/close.svg" } else { "icons/reload.svg" }, has_web).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(w) = &this.web {
                        if this.loading { w.stop() } else { w.reload() }
                    }
                    this.error = None;
                    cx.notify();
                })),
            )
            .child(
                div()
                    .id("browser-address")
                    .key_context("BrowserAddress")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .px(px(10.))
                    .mx(px(4.))
                    .rounded(px(7.))
                    .bg(theme::rgb(theme::APP_BG))
                    .border_1()
                    .border_color(theme::rgb(if address_focused { theme::ACCENT } else { theme::BORDER }))
                    .on_action(cx.listener(|this, _: &SuggestUp, _, cx| this.move_selection(false, cx)))
                    .on_action(cx.listener(|this, _: &SuggestDown, _, cx| this.move_selection(true, cx)))
                    .child(match &self.icon {
                        Some(p) => gpui::img(p.clone()).size(px(14.)).flex_none().into_any_element(),
                        None => gpui::svg().path("icons/globe.svg").size(px(14.)).flex_none().text_color(theme::rgb(theme::TEXT_FAINT)).into_any_element(),
                    })
                    .child(div().flex_1().min_w_0().overflow_hidden().child(self.address.clone())),
            )
            .when_some(download, |d, (name, path, state)| {
                let label = match state {
                    DownloadState::Started => format!("Descargando {name}…"),
                    DownloadState::Done => name.clone(),
                    DownloadState::Failed => format!("Falló: {name}"),
                };
                d.child(
                    div()
                        .id("browser-download")
                        .flex()
                        .flex_none()
                        .max_w(px(200.))
                        .items_center()
                        .gap(px(5.))
                        .h(px(26.))
                        .px(px(8.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::rgb(theme::HOVER)))
                        .text_size(px(11.5))
                        .text_color(theme::rgb(if state == DownloadState::Failed { theme::DELETED } else { theme::TEXT_MUTED }))
                        .child(gpui::svg().path("icons/download.svg").size(px(13.)).flex_none().text_color(theme::rgb(theme::TEXT_MUTED)))
                        .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
                        .tooltip(move |_, cx| cx.new(|_| crate::git_panel::DynTooltip("Mostrar en Finder".into())).into())
                        .on_click(move |_, _, _| {
                            crate::sys::detach(crate::sys::command("open").arg("-R").arg(&path));
                        }),
                )
            })
            .child(
                btn("browser-external", "icons/external.svg", has_web)
                    .tooltip(|_, cx| cx.new(|_| crate::git_panel::DynTooltip("Abrir en el navegador del sistema".into())).into())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_externally(cx))),
            )
            .child(
                btn("browser-full", if self.full { "icons/shrink.svg" } else { "icons/expand.svg" }, true)
                    .tooltip(|_, cx| cx.new(|_| crate::git_panel::DynTooltip("Tamaño completo (⌘⇧↵)".into())).into())
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(BrowserEvent::ToggleFullSize))),
            )
    }

    fn render_suggestions(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("browser-suggestions")
            .occlude()
            .absolute()
            .top(px(36.))
            .left(px(96.))
            .right(px(80.))
            .py(px(4.))
            .rounded(px(8.))
            .bg(theme::rgb(theme::SIDEBAR_BG))
            .border_1()
            .border_color(theme::rgb(theme::BORDER))
            .shadow_lg();
        for (ix, v) in self.suggestions.iter().enumerate() {
            let url = v.url.clone();
            let icon = super::favicon::cached(super::host(&v.url));
            let title = if v.title.is_empty() { super::display_url(&v.url) } else { v.title.clone() };
            list = list.child(
                div()
                    .id(("browser-suggestion", ix))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .px(px(10.))
                    .cursor_pointer()
                    .when(self.selected == Some(ix), |d| d.bg(theme::rgb(theme::SELECTED)))
                    .hover(|s| s.bg(theme::rgb(theme::HOVER)))
                    .child(match icon {
                        Some(p) => gpui::img(p).size(px(14.)).flex_none().into_any_element(),
                        None => gpui::svg().path("icons/globe.svg").size(px(14.)).flex_none().text_color(theme::rgb(theme::TEXT_FAINT)).into_any_element(),
                    })
                    .child(div().flex_none().max_w(relative(0.55)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.5)).text_color(theme::rgb(theme::TEXT)).child(title))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(super::display_url(&v.url)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.navigate(&url, cx);
                        window.focus(&this.focus);
                    })),
            );
        }
        list
    }

    fn render_find(&self, input: Entity<TextInput>, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("BrowserFind")
            .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(32.))
            .px(px(10.))
            .bg(theme::rgb(theme::TABBAR_BG))
            .border_b_1()
            .border_color(theme::rgb(theme::BORDER))
            .child(gpui::svg().path("icons/search.svg").size(px(13.)).text_color(theme::rgb(theme::TEXT_MUTED)))
            .child(div().w(px(260.)).h(px(24.)).px(px(8.)).flex().items_center().rounded(px(5.)).bg(theme::rgb(theme::APP_BG)).border_1().border_color(theme::rgb(theme::BORDER)).child(input))
            .child(div().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_FAINT)).child("↵ siguiente · ⇧↵ anterior · esc cerrar"))
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if let Some(url) = self.blocked.clone() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .bg(theme::rgb(theme::EDITOR_BG))
                .child(gpui::svg().path("icons/lock.svg").size(px(28.)).text_color(theme::rgb(theme::TEXT_FAINT)))
                .child(div().text_size(px(15.)).text_color(theme::rgb(theme::TEXT)).child("Sitio bloqueado"))
                .child(div().text_size(px(12.5)).text_color(theme::rgb(theme::TEXT_MUTED)).child(format!("{} está bloqueado ahora (Bloqueo de sitios).", super::host(&url))))
                .into_any_element();
        }
        if let Some(err) = self.error.clone() {
            let url = self.url.clone();
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .bg(theme::rgb(theme::EDITOR_BG))
                .child(gpui::svg().path("icons/offline.svg").size(px(28.)).text_color(theme::rgb(theme::TEXT_FAINT)))
                .child(div().text_size(px(15.)).text_color(theme::rgb(theme::TEXT)).child("No se pudo abrir la página"))
                .child(div().max_w(px(520.)).text_size(px(12.5)).text_color(theme::rgb(theme::TEXT_MUTED)).child(err))
                .child(div().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(super::display_url(&url)))
                .child(
                    div()
                        .id("browser-retry")
                        .mt(px(6.))
                        .px(px(12.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(theme::rgb(theme::SELECTED))
                        .hover(|s| s.bg(theme::rgb(theme::HOVER)))
                        .text_size(px(12.))
                        .text_color(theme::rgb(theme::TEXT))
                        .child("Reintentar")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.navigate(&url, cx))),
                )
                .into_any_element();
        }
        // The native page covers whatever is drawn under it: hidden while the suggestions are open.
        let show_page = self.suggestions.is_empty() && (self.web.is_some() || self.initial.is_some());
        if show_page {
            let web = self.ensure_web(cx);
            return div().size_full().bg(theme::rgb(theme::EDITOR_BG)).child(super::webview::slot(web)).into_any_element();
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .bg(theme::rgb(theme::EDITOR_BG))
            .when(self.web.is_none(), |d| {
                d.child(gpui::svg().path("icons/globe.svg").size(px(36.)).text_color(theme::rgb(theme::TEXT_FAINT)))
                    .child(div().text_size(px(13.)).text_color(theme::rgb(theme::TEXT_MUTED)).child("Escribe una dirección o una búsqueda"))
                    .child(div().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child("⌘L barra · ⌘T nuevo tab · ⌘⇧↵ tamaño completo"))
            })
            .into_any_element()
    }
}

impl Render for BrowserPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_pending) && !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus);
        }
        let toolbar = self.render_toolbar(window, cx).into_any_element();
        let find = self.find.as_ref().map(|(i, _)| i.clone()).map(|i| self.render_find(i, cx).into_any_element());
        let body = self.render_body(cx);
        let suggestions = (!self.suggestions.is_empty()).then(|| self.render_suggestions(cx).into_any_element());
        let progress = self.loading.then_some(self.progress.clamp(0.05, 1.));
        div()
            .id("browser")
            .key_context("Browser")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &FocusAddress, window, cx| this.focus_address(window, cx)))
            .on_action(cx.listener(|this, _: &Reload, _, cx| {
                this.error = None;
                match (&this.web, this.url.is_empty()) {
                    (Some(w), _) => w.reload(),
                    (None, false) => {
                        let u = this.url.clone();
                        this.navigate(&u, cx);
                    }
                    _ => {}
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &GoBack, _, _| {
                if let Some(w) = &this.web {
                    w.go_back();
                }
            }))
            .on_action(cx.listener(|this, _: &GoForward, _, _| {
                if let Some(w) = &this.web {
                    w.go_forward();
                }
            }))
            .on_action(cx.listener(|_, _: &NewTab, _, cx| cx.emit(BrowserEvent::NewTab)))
            .on_action(cx.listener(|_, _: &ToggleFullSize, _, cx| cx.emit(BrowserEvent::ToggleFullSize)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, _| this.zoom_by(Some(1.1))))
            .on_action(cx.listener(|this, _: &ZoomOut, _, _| this.zoom_by(Some(1. / 1.1))))
            .on_action(cx.listener(|this, _: &ZoomReset, _, _| this.zoom_by(None)))
            .on_action(cx.listener(|this, _: &crate::editor_view::Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &crate::editor_view::Copy, _, _| this.web_command("copy:")))
            .on_action(cx.listener(|this, _: &crate::editor_view::Cut, _, _| this.web_command("cut:")))
            .on_action(cx.listener(|this, _: &crate::editor_view::Paste, _, _| this.web_command("paste:")))
            .on_action(cx.listener(|this, _: &crate::editor_view::SelectAll, _, _| this.web_command("selectAll:")))
            .on_action(cx.listener(|this, _: &crate::editor_view::Undo, _, _| this.web_command("undo:")))
            .on_action(cx.listener(|this, _: &crate::editor_view::Redo, _, _| this.web_command("redo:")))
            .on_action(cx.listener(|this, _: &SelectWordLeft, _, _| this.web_command("moveWordLeftAndModifySelection:")))
            .on_action(cx.listener(|this, _: &SelectWordRight, _, _| this.web_command("moveWordRightAndModifySelection:")))
            .on_action(cx.listener(|this, _: &SelectLineStart, _, _| this.web_command("moveToLeftEndOfLineAndModifySelection:")))
            .on_action(cx.listener(|this, _: &SelectLineEnd, _, _| this.web_command("moveToRightEndOfLineAndModifySelection:")))
            .on_action(cx.listener(|this, _: &SelectParagraphUp, _, _| this.web_command("moveParagraphBackwardAndModifySelection:")))
            .on_action(cx.listener(|this, _: &SelectParagraphDown, _, _| this.web_command("moveParagraphForwardAndModifySelection:")))
            .on_action(cx.listener(|this, _: &SelectDocStart, _, _| this.web_command("moveToBeginningOfDocumentAndModifySelection:")))
            .on_action(cx.listener(|this, _: &SelectDocEnd, _, _| this.web_command("moveToEndOfDocumentAndModifySelection:")))
            .child(toolbar)
            .child(div().h(px(2.)).flex_none().w_full().when_some(progress, |d, p| d.child(div().h_full().w(relative(p as f32)).bg(theme::rgb(theme::ACCENT)))))
            .children(find)
            .child(div().flex_1().min_h_0().child(body))
            .children(suggestions)
    }
}

impl BrowserPage {
    fn web_command(&self, selector: &str) {
        if let Some(w) = &self.web {
            w.command(selector);
        }
    }
}

impl Focusable for BrowserPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
