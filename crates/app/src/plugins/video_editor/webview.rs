//! The preview stage: a native `WKWebView` laid over the GPUI window at the stage's bounds (same
//! trick as `video_player`: GPUI can't host native views, so the slot paints nothing and moves the
//! view there every frame; `end_frame` hides the stages not painted this frame).
//!
//! The page is shown at its real size (W×H) scaled with `pageZoom`, so `window.innerWidth` is the
//! video's width. Inside it `stage.js` plays, draws the overlay and posts messages that arrive on
//! the channel given to `Stage::new`.
#![allow(unexpected_cfgs)] // objc 0.2 macros

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Bounds, IntoElement, Pixels, Styled, Window, canvas};
use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
use objc::{class, msg_send, sel, sel_impl};

use crate::video_player::{Id, generation, gpui_view, restore_responder};

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

pub const STAGE_JS: &str = include_str!("../../../assets/video-editor/stage.js");

#[repr(C)]
#[derive(Clone, Copy)]
struct NSRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
unsafe impl objc::Encode for NSRect {
    fn encode() -> objc::Encoding {
        unsafe { objc::Encoding::from_str("{CGRect={CGPoint=dd}{CGSize=dd}}") }
    }
}

thread_local! {
    static STAGES: RefCell<Vec<Weak<Stage>>> = const { RefCell::new(Vec::new()) };
    static SINKS: RefCell<HashMap<u64, UnboundedSender<String>>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

fn ns_string(s: &str) -> Id {
    let bytes = std::ffi::CString::new(s.replace('\0', "")).unwrap_or_default();
    unsafe { msg_send![class!(NSString), stringWithUTF8String: bytes.as_ptr()] }
}

/// `WKWebView` that never takes the keyboard (GPUI keeps it) but still gets the mouse.
fn web_class() -> &'static Class {
    const NAME: &str = "JTStageWebView";
    if let Some(c) = Class::get(NAME) {
        return c;
    }
    extern "C" fn no(_: &Object, _: Sel) -> BOOL {
        NO
    }
    let mut decl = objc::declare::ClassDecl::new(NAME, class!(WKWebView)).expect("stage web view class");
    unsafe {
        decl.add_method(sel!(acceptsFirstResponder), no as extern "C" fn(&Object, Sel) -> BOOL);
        decl.add_method(sel!(becomeFirstResponder), no as extern "C" fn(&Object, Sel) -> BOOL);
    }
    decl.register()
}

/// Receives `webkit.messageHandlers.studio.postMessage(string)` and forwards it to the stage's channel.
fn handler_class() -> &'static Class {
    const NAME: &str = "JTStageHandler";
    if let Some(c) = Class::get(NAME) {
        return c;
    }
    extern "C" fn received(this: &Object, _: Sel, _controller: Id, message: Id) {
        unsafe {
            let id: u64 = *this.get_ivar("stage_id");
            let body: Id = msg_send![message, body];
            let is_string: BOOL = msg_send![body, isKindOfClass: class!(NSString)];
            if body.is_null() || is_string == NO {
                return;
            }
            let c: *const std::os::raw::c_char = msg_send![body, UTF8String];
            if c.is_null() {
                return;
            }
            let text = std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned();
            SINKS.with(|s| {
                if let Some(tx) = s.borrow().get(&id) {
                    let _ = tx.unbounded_send(text);
                }
            });
        }
    }
    let mut decl = objc::declare::ClassDecl::new(NAME, class!(NSObject)).expect("stage handler class");
    decl.add_ivar::<u64>("stage_id");
    if let Some(p) = objc::runtime::Protocol::get("WKScriptMessageHandler") {
        decl.add_protocol(p);
    }
    unsafe { decl.add_method(sel!(userContentController:didReceiveScriptMessage:), received as extern "C" fn(&Object, Sel, Id, Id)) };
    decl.register()
}

pub struct Stage {
    id: u64,
    view: Id,
    handler: Id,
    host: Cell<Id>,
    painted_gen: Cell<u64>,
    last: Cell<Option<(f64, f64, f64, f64)>>,
    zoom: Cell<f64>,
    hidden: Cell<bool>,
}

impl Stage {
    /// A hidden stage; page messages go to `tx` (JSON strings).
    pub fn new(tx: UnboundedSender<String>) -> Rc<Self> {
        let id = NEXT.with(|n| n.replace(n.get() + 1));
        SINKS.with(|s| s.borrow_mut().insert(id, tx));
        let (view, handler) = unsafe {
            let cfg: Id = msg_send![class!(WKWebViewConfiguration), new];
            // WKAudiovisualMediaTypeNone = 0: the soundtrack plays without a click.
            let _: () = msg_send![cfg, setMediaTypesRequiringUserActionForPlayback: 0usize];
            let ucc: Id = msg_send![cfg, userContentController];
            let handler: Id = msg_send![handler_class(), alloc];
            let handler: Id = msg_send![handler, init];
            (*handler).set_ivar("stage_id", id);
            let _: () = msg_send![ucc, addScriptMessageHandler: handler name: ns_string("studio")];
            let script: Id = msg_send![class!(WKUserScript), alloc];
            // WKUserScriptInjectionTimeAtDocumentStart = 0
            let script: Id = msg_send![script, initWithSource: ns_string(STAGE_JS) injectionTime: 0isize forMainFrameOnly: YES];
            let _: () = msg_send![ucc, addUserScript: script];
            let _: () = msg_send![script, release];
            let view: Id = msg_send![web_class(), alloc];
            let view: Id = msg_send![view, initWithFrame: NSRect { x: 0., y: 0., w: 1., h: 1. } configuration: cfg];
            let _: () = msg_send![cfg, release];
            let black: Id = msg_send![class!(NSColor), blackColor];
            let _: () = msg_send![view, setUnderPageBackgroundColor: black];
            let _: () = msg_send![view, setHidden: YES];
            (view, handler)
        };
        let s = Rc::new(Self { id, view, handler, host: Cell::new(std::ptr::null_mut()), painted_gen: Cell::new(0), last: Cell::new(None), zoom: Cell::new(0.), hidden: Cell::new(true) });
        STAGES.with(|l| {
            let mut l = l.borrow_mut();
            l.retain(|w| w.strong_count() > 0);
            l.push(Rc::downgrade(&s));
        });
        s
    }

    /// Loads a page (never from the cache).
    pub fn load(&self, url: &str) {
        unsafe {
            let u: Id = msg_send![class!(NSURL), URLWithString: ns_string(url)];
            if u.is_null() {
                return;
            }
            // NSURLRequestReloadIgnoringLocalCacheData = 1
            let req: Id = msg_send![class!(NSURLRequest), requestWithURL: u cachePolicy: 1usize timeoutInterval: 60f64];
            let _: Id = msg_send![self.view, loadRequest: req];
        }
    }

    /// Runs JS in the page (fire and forget).
    pub fn eval(&self, js: &str) {
        unsafe {
            let _: () = msg_send![self.view, evaluateJavaScript: ns_string(js) completionHandler: std::ptr::null_mut::<Object>()];
        }
    }

    /// Stops the page (and its sound) by leaving it.
    pub fn blank(&self) {
        self.load("about:blank");
    }

    fn set_hidden(&self, hide: bool) {
        if self.hidden.replace(hide) != hide {
            let v: BOOL = if hide { YES } else { NO };
            unsafe {
                let _: () = msg_send![self.view, setHidden: v];
                if hide {
                    // Hidden, WebKit still takes file drags over its frame: collapse it (the
                    // next `place` restores it).
                    let _: () = msg_send![self.view, setFrame: NSRect { x: 0., y: 0., w: 0., h: 0. }];
                    self.last.set(None);
                }
            }
            if hide {
                self.eval("window.__studio&&window.__studio.pause()");
                restore_responder(self.host.get(), self.view);
            }
        }
    }

    /// Fits a `size` video in `bounds` and shows the view there.
    fn place(&self, window: &Window, bounds: Bounds<Pixels>, size: (u32, u32)) {
        let Some(host) = gpui_view(window) else { return };
        unsafe {
            let content: Id = msg_send![host, superview];
            if content.is_null() {
                return;
            }
            if self.host.get() != host {
                if !self.host.get().is_null() && !window.is_window_active() {
                    return;
                }
                let sup: Id = msg_send![self.view, superview];
                if !sup.is_null() {
                    let _: () = msg_send![self.view, removeFromSuperview];
                }
                // NSWindowAbove = 1
                let _: () = msg_send![content, addSubview: self.view positioned: 1isize relativeTo: host];
                self.host.set(host);
                self.last.set(None);
            }
            let cb: NSRect = msg_send![content, bounds];
            let (bx, by, bw, bh) = (f64::from(f32::from(bounds.origin.x)), f64::from(f32::from(bounds.origin.y)), f64::from(f32::from(bounds.size.width)), f64::from(f32::from(bounds.size.height)));
            let (vw, vh) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
            let k = (bw / vw).min(bh / vh).max(0.01);
            let (w, h) = (vw * k, vh * k);
            let (x, y) = (bx + (bw - w) / 2., by + (bh - h) / 2.);
            let flipped: BOOL = msg_send![content, isFlipped];
            let fy = if flipped != NO { y } else { cb.h - y - h };
            let r = (x, fy, w.max(1.), h.max(1.));
            if self.last.replace(Some(r)) != Some(r) {
                let _: () = msg_send![self.view, setFrame: NSRect { x: r.0, y: r.1, w: r.2, h: r.3 }];
            }
            if (self.zoom.get() - k).abs() > 1e-4 {
                self.zoom.set(k);
                let _: () = msg_send![self.view, setPageZoom: k];
                self.eval(&format!("window.__studio&&window.__studio.cfg({{k:{k}}})"));
            }
        }
        self.painted_gen.set(generation());
        self.set_hidden(false);
    }

    /// Scale of the video in the stage (page pixels → screen points) from the last paint.
    pub fn scale(&self) -> f64 {
        self.zoom.get()
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        SINKS.with(|s| s.borrow_mut().remove(&self.id));
        unsafe {
            let cfg: Id = msg_send![self.view, configuration];
            let ucc: Id = msg_send![cfg, userContentController];
            let _: () = msg_send![ucc, removeScriptMessageHandlerForName: ns_string("studio")];
            let _: () = msg_send![ucc, removeAllUserScripts];
            self.load("about:blank");
            restore_responder(self.host.get(), self.view);
            let _: () = msg_send![self.view, removeFromSuperview];
            let _: () = msg_send![self.view, release];
            let _: () = msg_send![self.handler, release];
        }
    }
}

/// Empty element filling its parent; the video is shown over it, fitted.
pub fn stage_slot(stage: Rc<Stage>, size: (u32, u32)) -> impl IntoElement {
    canvas(|_, _, _| {}, move |bounds, _, window: &mut Window, _: &mut App| stage.place(window, bounds, size)).size_full()
}

/// Called by `video_player::frame_end` for each window: hides stages not painted this frame.
pub fn end_frame(host: Id, suppress: bool, generation: u64) {
    STAGES.with(|l| {
        for s in l.borrow().iter().filter_map(Weak::upgrade) {
            if s.host.get() == host && (suppress || s.painted_gen.get() != generation) {
                s.set_hidden(true);
            }
        }
    });
}
