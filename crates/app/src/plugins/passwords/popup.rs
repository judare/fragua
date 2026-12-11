//! Floating panels over other apps (non-activating, so the app keeps the keyboard):
//!
//! * **Suggest**: under a focused login field, the accounts for that site / app. Clicking one
//!   asks for Touch ID and fills the form. With the global hotkey it opens as a **picker**
//!   (search box, ↑/↓, Enter, Esc) over every saved account.
//!   In Fragua's own browser the page reports the field (`WebField`) and is filled with
//!   JavaScript instead of typing.
//! * **SavePrompt**: after a login in a browser, "Save this password?" (or "Update…").

use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, ClickEvent, Context, Entity, Focusable, FontWeight, Global, Pixels, Render, SharedString, Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, point, prelude::*, px, size, svg,
};

use super::ax::{self, Field};
use super::browser::Capture;
use super::vault::{self, Entry};
use super::{auth, open_in_fragua};
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;

const W: f32 = 320.;
const ROW_H: f32 = 44.;
const HEAD_H: f32 = 34.;
const FOOT_H: f32 = 34.;
const SEARCH_H: f32 = 40.;
const PICKER_ROWS: usize = 6;
const SUGGEST_ROWS: usize = 4;

#[derive(Default)]
struct Popups {
    suggest: Option<WindowHandle<Suggest>>,
    save: Option<WindowHandle<SavePrompt>>,
    /// Fields where the suggestion was closed or already used (don't show it again there).
    dismissed: Vec<ax::El>,
}

impl Global for Popups {}

fn popups(cx: &mut App) -> &mut Popups {
    cx.default_global::<Popups>()
}

fn options(bounds: Bounds<Pixels>, focus: bool, cx: &App) -> WindowOptions {
    let center = bounds.center();
    let display_id = cx.displays().iter().find(|d| d.bounds().contains(&center)).map(|d| d.id());
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("dev.juan.terminal".into()),
        ..Default::default()
    }
}

/// Screen area (top-left origin) of the display that has `(x, y)`.
fn screen_at(x: f32, y: f32, cx: &App) -> Bounds<Pixels> {
    let p = point(px(x), px(y));
    cx.displays().into_iter().find(|d| d.bounds().contains(&p)).or_else(|| cx.primary_display()).map(|d| d.bounds()).unwrap_or(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))))
}

/// Under the field (above it when there's no room), inside its screen.
fn anchored(frame: (f64, f64, f64, f64), h: f32, cx: &App) -> Bounds<Pixels> {
    let (x, y, fw, fh) = (frame.0 as f32, frame.1 as f32, frame.2 as f32, frame.3 as f32);
    let scr = screen_at(x + fw / 2., y + fh / 2., cx);
    let (left, top) = (f32::from(scr.origin.x), f32::from(scr.origin.y));
    let (right, bottom) = (left + f32::from(scr.size.width), top + f32::from(scr.size.height));
    let mut oy = y + fh + 4.;
    if oy + h > bottom - 8. {
        oy = (y - h - 4.).max(top + 28.);
    }
    let ox = x.clamp(left + 8., (right - W - 8.).max(left + 8.));
    Bounds::new(point(px(ox), px(oy)), size(px(W), px(h)))
}

#[cfg(not(target_os = "macos"))]
fn float_everywhere(_window: &Window) {}

#[cfg(target_os = "macos")]
/// Show on every Space, also over full-screen apps (where the login field may be).
#[allow(unexpected_cfgs)] // objc 0.2 macros
fn float_everywhere(window: &Window) {
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(RawWindowHandle::AppKit(h)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        unsafe {
            let view = h.ns_view.as_ptr() as *mut Object;
            let ns: *mut Object = msg_send![view, window];
            if !ns.is_null() {
                // canJoinAllSpaces | fullScreenAuxiliary
                let _: () = msg_send![ns, setCollectionBehavior: (1usize << 0) | (1usize << 8)];
            }
        }
    }
}

fn close_window<V: 'static>(h: WindowHandle<V>, cx: &mut App) {
    let _ = h.update(cx, |_, window, _| window.remove_window());
}

/// A login field focused in Fragua's own browser.
#[derive(Clone)]
pub struct WebField {
    /// Tab (web view) it belongs to.
    pub view: u64,
    pub host: String,
    /// On screen, top-left origin (like an Accessibility frame).
    pub frame: (f64, f64, f64, f64),
    /// Writes the username and password into the page.
    pub fill: std::rc::Rc<dyn Fn(&str, &str)>,
}

/// A login field of Fragua's browser got focus (`Some`) or focus left it / the page changed
/// (`None` with the tab's id).
pub fn on_web_focus(view: u64, field: Option<WebField>, cx: &mut App) {
    let current = popups(cx).suggest.filter(|h| h.read(cx).is_ok_and(|s| s.web.as_ref().is_some_and(|w| w.view == view) && s.status.is_none()));
    let Some(field) = field else {
        if let Some(h) = current {
            popups(cx).suggest = None;
            close_window(h, cx);
        }
        return;
    };
    if super::suppressed() {
        return;
    }
    if let Some(h) = popups(cx).suggest
        && h.read(cx).is_ok_and(|s| s.picker || s.status.is_some())
    {
        return;
    }
    let matches = vault::matching(Some(&vault::host_of(&field.host)), None);
    if matches.is_empty() {
        if let Some(h) = current {
            popups(cx).suggest = None;
            close_window(h, cx);
        }
        return;
    }
    let (frame, host) = (field.frame, vault::host_of(&field.host));
    show_at(None, Some(field), matches, false, Some(frame), cx);
    if let Some(h) = popups(cx).suggest {
        let _ = h.update(cx, |s, _, _| s.host = Some(host));
    }
}

/// The tab's page started going elsewhere: its suggestions close, even while a fill waits for
/// Touch ID (that fill is dropped: the credentials were picked for the page that's leaving).
pub fn on_web_navigation(view: u64, cx: &mut App) {
    let Some(h) = popups(cx).suggest else { return };
    if h.read(cx).is_ok_and(|s| s.web.as_ref().is_some_and(|w| w.view == view)) {
        popups(cx).suggest = None;
        close_window(h, cx);
    }
}

// ---- events from the watcher -----------------------------------------------------------------

/// A login field got focus (`Some`) or focus left it (`None`).
pub fn on_focus(field: Option<Field>, cx: &mut App) {
    let Some(field) = field else {
        // Leave the picker (keyboard) alone; close the passive suggestion.
        if let Some(h) = popups(cx).suggest
            && h.read(cx).is_ok_and(|s| !s.picker && s.status.is_none())
        {
            popups(cx).suggest = None;
            close_window(h, cx);
        }
        return;
    };
    if popups(cx).dismissed.iter().any(|d| *d == field.el) {
        return;
    }
    if let Some(h) = popups(cx).suggest
        && h.read(cx).is_ok_and(|s| s.picker || s.status.is_some())
    {
        return;
    }
    let bundle = (!ax::is_browser(&field.bundle)).then(|| field.bundle.clone());
    let matches = vault::matching(field.host.as_deref(), bundle.as_deref());
    if matches.is_empty() {
        on_focus(None, cx);
        return;
    }
    show(Some(field), matches, false, cx);
}

/// The global hotkey: picker over everything, the current field's accounts first.
pub fn on_hotkey(field: Option<Field>, front: Option<(String, String)>, cx: &mut App) {
    let (host, bundle) = match &field {
        Some(f) => (f.host.clone(), (!ax::is_browser(&f.bundle)).then(|| f.bundle.clone())),
        None => (None, front.as_ref().map(|(b, _)| b.clone()).filter(|b| !ax::is_browser(b))),
    };
    let matches = vault::matching(host.as_deref(), bundle.as_deref());
    show(field, matches, true, cx);
    if let Some(h) = popups(cx).suggest {
        let _ = h.update(cx, |s, _, _| {
            if s.field.is_none()
                && let Some((b, n)) = front
            {
                s.bundle = Some(b).filter(|b| !ax::is_browser(b));
                s.app_name = n;
            }
        });
    }
}

fn show(field: Option<Field>, matches: Vec<Entry>, picker: bool, cx: &mut App) {
    let frame = field.as_ref().map(|f| f.frame);
    show_at(field, None, matches, picker, frame, cx);
}

fn show_at(field: Option<Field>, web: Option<WebField>, matches: Vec<Entry>, picker: bool, frame: Option<(f64, f64, f64, f64)>, cx: &mut App) {
    if let Some(h) = popups(cx).suggest.take() {
        close_window(h, cx);
    }
    let rows = if picker { PICKER_ROWS } else { matches.len().clamp(1, SUGGEST_ROWS) };
    let h = HEAD_H + rows as f32 * ROW_H + FOOT_H + if picker { SEARCH_H } else { 0. } + 8.;
    let bounds = match frame {
        Some(f) => anchored(f, h, cx),
        None => {
            let scr = cx.primary_display().map(|d| d.bounds()).unwrap_or(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
            let c = scr.center();
            Bounds::new(point(c.x - px(W / 2.), scr.origin.y + scr.size.height * 0.28), size(px(W), px(h)))
        }
    };
    let opened = cx.open_window(options(bounds, picker, cx), |window, cx| {
        float_everywhere(window);
        cx.new(|cx| {
            let mut s = Suggest::new(field, matches, picker, window, cx);
            s.web = web;
            s
        })
    });
    match opened {
        Ok(h) => popups(cx).suggest = Some(h),
        Err(e) => crate::startup_log(&format!("passwords popup: {e:#}")),
    }
}

// ---- Suggest / picker ---------------------------------------------------------------------------

pub struct Suggest {
    field: Option<Field>,
    /// The field is in Fragua's browser (filled with JavaScript).
    web: Option<WebField>,
    host: Option<String>,
    bundle: Option<String>,
    app_name: String,
    matches: Vec<Entry>,
    all: Vec<Entry>,
    picker: bool,
    search: Option<Entity<TextInput>>,
    selected: usize,
    status: Option<SharedString>,
    _subs: Vec<Subscription>,
}

impl Suggest {
    fn new(field: Option<Field>, matches: Vec<Entry>, picker: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let search = picker.then(|| {
            let s = cx.new(|cx| TextInput::new("Buscar cuenta…", cx));
            subs.push(cx.subscribe_in(&s, window, |this: &mut Self, _, e: &TextInputEvent, window, cx| match e {
                TextInputEvent::Changed => {
                    this.selected = 0;
                    cx.notify();
                }
                TextInputEvent::Submit { .. } => this.pick_selected(window, cx),
                TextInputEvent::Cancel => this.close(window, cx),
            }));
            window.focus(&s.read(cx).focus_handle(cx));
            s
        });
        if picker {
            let me = window.window_handle();
            let weak = cx.weak_entity();
            subs.push(cx.intercept_keystrokes(move |ev, window, cx| {
                if window.window_handle() != me {
                    return;
                }
                let Some(this) = weak.upgrade() else { return };
                let k = ev.keystroke.key.clone();
                let handled = this.update(cx, |this, cx| match k.as_str() {
                    "down" => {
                        this.selected += 1;
                        cx.notify();
                        true
                    }
                    "up" => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        true
                    }
                    _ => false,
                });
                if handled {
                    cx.stop_propagation();
                }
            }));
            // Clicking elsewhere closes the picker.
            subs.push(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() && this.status.is_none() {
                    this.close(window, cx);
                }
            }));
        }
        let host = field.as_ref().and_then(|f| f.host.clone());
        let bundle = field.as_ref().map(|f| f.bundle.clone()).filter(|b| !ax::is_browser(b));
        let app_name = field.as_ref().map(|f| f.app_name.clone()).unwrap_or_default();
        Self { field, web: None, host, bundle, app_name, matches, all: if picker { vault::load() } else { Vec::new() }, picker, search, selected: 0, status: None, _subs: subs }
    }

    /// What the list shows: this context's accounts, then (picker) the rest, filtered.
    fn visible(&self, cx: &App) -> Vec<(Entry, bool)> {
        if !self.picker {
            return self.matches.iter().take(SUGGEST_ROWS).map(|e| (e.clone(), true)).collect();
        }
        let q = self.search.as_ref().map(|s| s.read(cx).content.clone()).unwrap_or_default();
        let mut out: Vec<(Entry, bool)> = vault::search(&self.matches, &q).into_iter().map(|e| (e, true)).collect();
        for e in vault::search(&self.all, &q) {
            if !out.iter().any(|(o, _)| o.id == e.id) {
                out.push((e, false));
            }
        }
        out.truncate(PICKER_ROWS);
        out
    }

    fn context_label(&self) -> String {
        match (&self.host, &self.bundle) {
            (Some(h), _) => h.clone(),
            (None, Some(_)) if !self.app_name.is_empty() => self.app_name.clone(),
            _ => "Contraseñas".into(),
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = &self.field {
            let d = &mut popups(cx).dismissed;
            d.push(f.el.clone());
            if d.len() > 30 {
                d.remove(0);
            }
        }
        popups(cx).suggest = None;
        window.remove_window();
    }

    fn pick_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.visible(cx);
        if let Some((e, _)) = list.get(self.selected.min(list.len().saturating_sub(1))) {
            self.fill(e.clone(), window, cx);
        }
    }

    fn fill(&mut self, e: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.status.is_some() {
            return;
        }
        self.status = Some("Confirma con Touch ID…".into());
        cx.notify();
        let field = self.field.clone();
        // Typing into the form moves the focus between its fields: no suggestions meanwhile.
        if let Some(f) = &field {
            let d = &mut popups(cx).dismissed;
            d.extend([Some(f.el.clone()), f.username.clone(), f.password.clone()].into_iter().flatten());
        }
        super::suppress(Duration::from_secs(30));
        let reason = format!("rellenar la contraseña de {}", e.title);
        if let Some(web) = self.web.clone() {
            cx.spawn_in(window, async move |this, cx| {
                let user = e.username.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        if !auth::authenticate(&reason) {
                            return Err(None::<String>);
                        }
                        let pw = vault::password(&e.id).map_err(|err| Some(format!("{err:#}")))?;
                        vault::touch(&e.id);
                        Ok(pw)
                    })
                    .await;
                super::suppress(Duration::from_millis(1500));
                let _ = this.update_in(cx, |this, window, cx| match res {
                    Ok(pw) => {
                        this.close(window, cx);
                        (web.fill)(&user, &pw);
                    }
                    Err(None) => {
                        this.status = None;
                        cx.notify();
                    }
                    Err(Some(msg)) => {
                        this.status = Some(msg.into());
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if !auth::authenticate(&reason) {
                        return Err(None::<String>);
                    }
                    let pw = vault::password(&e.id).map_err(|err| Some(format!("{err:#}")))?;
                    let copied = match &field {
                        Some(f) => {
                            ax::fill(f, &e.username, &pw);
                            false
                        }
                        None => {
                            ax::copy_concealed(&pw, Duration::from_secs(45));
                            true
                        }
                    };
                    vault::touch(&e.id);
                    Ok(copied)
                })
                .await;
            super::suppress(Duration::from_millis(1500));
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok(false) => this.close(window, cx),
                Ok(true) => {
                    crate::notify::notify(crate::notify::Source::Plain, "Contraseña copiada", "", "Pégala con ⌘V; se borra del portapapeles en 45 s.");
                    this.close(window, cx)
                }
                Err(None) => {
                    this.status = None;
                    cx.notify();
                }
                Err(Some(msg)) => {
                    this.status = Some(msg.into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn new_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut e = Entry::default();
        if let Some(h) = &self.host {
            e.title = vault::registrable(h);
            e.sites = vec![h.clone()];
        } else if let Some(b) = &self.bundle {
            e.title = self.app_name.clone();
            e.apps = vec![b.clone()];
        }
        self.close(window, cx);
        open_in_fragua(Some(e), cx);
    }
}

fn row(id: SharedString, e: &Entry, selected: bool, faint: bool) -> gpui::Stateful<gpui::Div> {
    let initial = e.title.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "•".into());
    div()
        .id(id)
        .h(px(ROW_H))
        .mx(px(4.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(7.))
        .cursor_pointer()
        .when(selected, |d| d.bg(theme::rgb(theme::SELECTED)))
        .hover(|s| s.bg(theme::rgb(theme::SELECTED)))
        .child(
            div()
                .size(px(28.))
                .flex_none()
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::rgb(if faint { theme::HOVER } else { 0x1f5c47 }))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::rgb(0xffffff))
                .child(initial),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().text_size(px(13.)).text_color(theme::rgb(theme::TEXT)).truncate().child(e.title.clone()))
                .child(div().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_MUTED)).truncate().child(if e.username.is_empty() { "(sin usuario)".to_string() } else { e.username.clone() })),
        )
}

impl Render for Suggest {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.visible(cx);
        if self.selected >= list.len() && !list.is_empty() {
            self.selected = list.len() - 1;
        }
        let label = self.context_label();
        let can_add = self.host.is_some() || self.bundle.is_some();
        let mut rows = div().flex().flex_col().py(px(2.));
        if list.is_empty() {
            rows = rows.child(div().h(px(ROW_H)).px(px(14.)).flex().items_center().text_size(px(12.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(if self.all.is_empty() && self.matches.is_empty() {
                "Aún no tienes contraseñas guardadas."
            } else {
                "Nada coincide."
            }));
        }
        for (i, (e, here)) in list.into_iter().enumerate() {
            let entry = e.clone();
            rows = rows.child(row(format!("pw-row-{i}").into(), &e, self.picker && i == self.selected, !here).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.fill(entry.clone(), window, cx))));
        }
        div()
            .size_full()
            .p(px(4.))
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::rgb(0x34343a))
                    .bg(theme::rgb(theme::SIDEBAR_BG))
                    .shadow_lg()
                    .overflow_hidden()
                    .font_family(theme::UI_FONT)
                    .child(
                        div()
                            .h(px(HEAD_H))
                            .flex_none()
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(svg().path("icons/key.svg").size(px(13.)).text_color(theme::rgb(0x4fd1a5)))
                            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(label))
                            .child(
                                div()
                                    .id("pw-close")
                                    .size(px(20.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::rgb(theme::HOVER)))
                                    .child(svg().path("icons/close.svg").size(px(11.)).text_color(theme::rgb(theme::TEXT_FAINT)))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx))),
                            ),
                    )
                    .when_some(self.search.clone(), |d, s| {
                        d.child(
                            div()
                                .h(px(SEARCH_H - 8.))
                                .mx(px(8.))
                                .mb(px(6.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded(px(7.))
                                .border_1()
                                .border_color(theme::rgb(theme::BORDER))
                                .bg(theme::rgb(theme::EDITOR_BG))
                                .text_size(px(13.))
                                .child(svg().path("icons/search.svg").size(px(12.)).text_color(theme::rgb(theme::TEXT_FAINT)))
                                .child(div().flex_1().child(s)),
                        )
                    })
                    .child(div().flex_1().min_h_0().overflow_hidden().child(rows))
                    .child(
                        div()
                            .h(px(FOOT_H))
                            .flex_none()
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .border_t_1()
                            .border_color(theme::rgb(theme::BORDER))
                            .text_size(px(11.5))
                            .when_some(self.status.clone(), |d, s| d.child(div().flex_1().truncate().text_color(theme::rgb(theme::MODIFIED)).child(s)))
                            .when(self.status.is_none(), |d| {
                                d.child(
                                    div()
                                        .id("pw-open")
                                        .cursor_pointer()
                                        .text_color(theme::rgb(theme::TEXT_MUTED))
                                        .hover(|s| s.text_color(theme::rgb(theme::TEXT)))
                                        .child("Abrir en Fragua")
                                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                            this.close(window, cx);
                                            open_in_fragua(None, cx);
                                        })),
                                )
                                .child(div().flex_1())
                                .when(can_add, |d| {
                                    d.child(
                                        div()
                                            .id("pw-new")
                                            .cursor_pointer()
                                            .text_color(theme::rgb(0x4fd1a5))
                                            .hover(|s| s.text_color(theme::rgb(0x7fe3c1)))
                                            .child("+ Nueva")
                                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_here(window, cx))),
                                    )
                                })
                            }),
                    ),
            )
    }
}

// ---- Save prompt ------------------------------------------------------------------------------

/// A login sent in a browser: save it, or update the account it belongs to.
pub fn on_capture(c: Capture, cx: &mut App) {
    if !crate::plugins::setting(crate::plugins::PASSWORDS, "offer_save") {
        return;
    }
    cx.spawn(async move |cx| {
        // Keychain reads: off the main thread.
        let decision = cx
            .background_executor()
            .spawn(async move {
                let host = vault::host_of(&c.host);
                if host.is_empty() || vault::never_save(&host) {
                    return None;
                }
                let existing = vault::matching(Some(&host), None).into_iter().find(|e| e.username.eq_ignore_ascii_case(&c.username) || (e.username.is_empty() && c.username.is_empty()));
                match existing {
                    Some(e) if vault::password(&e.id).is_ok_and(|p| p == c.password) => None,
                    Some(e) => Some((c, host, Some(e))),
                    None => Some((c, host, None)),
                }
            })
            .await;
        if let Some((c, host, existing)) = decision {
            let _ = cx.update(|cx| show_save(c, host, existing, cx));
        }
    })
    .detach();
}

fn show_save(c: Capture, host: String, existing: Option<Entry>, cx: &mut App) {
    if let Some(h) = popups(cx).save.take() {
        close_window(h, cx);
    }
    let (w, h) = (340., 128.);
    let scr = cx.primary_display().map(|d| d.bounds()).unwrap_or(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
    let origin = point(scr.origin.x + scr.size.width - px(w + 14.), scr.origin.y + px(40.));
    let bounds = Bounds::new(origin, size(px(w), px(h)));
    match cx.open_window(options(bounds, false, cx), |window, cx| {
        float_everywhere(window);
        cx.new(|cx| SavePrompt::new(c, host, existing, cx))
    }) {
        Ok(h) => popups(cx).save = Some(h),
        Err(e) => crate::startup_log(&format!("passwords save prompt: {e:#}")),
    }
}

pub struct SavePrompt {
    capture: Capture,
    host: String,
    existing: Option<Entry>,
    status: Option<SharedString>,
    busy: bool,
}

impl SavePrompt {
    fn new(capture: Capture, host: String, existing: Option<Entry>, cx: &mut Context<Self>) -> Self {
        // Goes away by itself.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(40)).await;
            let _ = this.update(cx, |this, cx| {
                if !this.busy {
                    this.dismiss(cx);
                }
            });
        })
        .detach();
        Self { capture, host, existing, status: None, busy: false }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = popups(cx).save.take() {
            cx.defer(move |cx| close_window(h, cx));
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        let (c, host, existing) = (self.capture.clone(), self.host.clone(), self.existing.clone());
        // Changing a saved password is editing: Touch ID. A new one isn't.
        let needs_auth = existing.is_some();
        if needs_auth {
            self.status = Some("Confirma con Touch ID…".into());
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if needs_auth && !auth::authenticate(&format!("actualizar la contraseña de {host}")) {
                        return Err(None);
                    }
                    let entry = match existing {
                        Some(e) => e,
                        None => Entry { title: vault::registrable(&host), username: c.username.clone(), sites: vec![host.clone()], ..Default::default() },
                    };
                    vault::upsert(entry, Some(&c.password)).map_err(|e| Some(format!("{e:#}")))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(_) => {
                        super::changed();
                        this.dismiss(cx);
                    }
                    Err(None) => {
                        this.status = None;
                        cx.notify();
                    }
                    Err(Some(m)) => {
                        this.status = Some(m.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

fn small(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(11.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(12.))
        .when(primary, |d| d.bg(theme::rgb(0x1f7a5c)).hover(|s| s.bg(theme::rgb(0x25936e))).text_color(theme::rgb(0xffffff)).font_weight(FontWeight::SEMIBOLD))
        .when(!primary, |d| d.bg(theme::rgb(theme::HOVER)).hover(|s| s.bg(theme::rgb(theme::SELECTED))).text_color(theme::rgb(theme::TEXT)))
        .child(label)
}

impl Render for SavePrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let update = self.existing.is_some();
        let user = if self.capture.username.is_empty() { "(sin usuario)".to_string() } else { self.capture.username.clone() };
        div().size_full().p(px(4.)).child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(10.))
                .border_1()
                .border_color(theme::rgb(0x34343a))
                .bg(theme::rgb(theme::SIDEBAR_BG))
                .shadow_lg()
                .font_family(theme::UI_FONT)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(svg().path("icons/key.svg").size(px(14.)).text_color(theme::rgb(0x4fd1a5)))
                        .child(div().flex_1().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT)).child(if update { "¿Actualizar la contraseña?" } else { "¿Guardar la contraseña?" })),
                )
                .child(div().text_size(px(12.)).text_color(theme::rgb(theme::TEXT_MUTED)).truncate().child(format!("{} · {}", self.host, user)))
                .when_some(self.status.clone(), |d, s| d.child(div().text_size(px(11.5)).text_color(theme::rgb(theme::MODIFIED)).truncate().child(s)))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(small("pw-save", if update { "Actualizar" } else { "Guardar" }, true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))))
                        .when(!update, |d| {
                            d.child(small("pw-never", "Nunca aquí", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                vault::add_never_save(&this.host);
                                this.dismiss(cx);
                            })))
                        })
                        .child(div().flex_1())
                        .child(small("pw-later", "Ahora no", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss(cx)))),
                ),
        )
    }
}
