//! Non-macOS stand-in: the browser plugin is macOS-only (`plugins::available`), so these are never
//! reached; they only keep the crate compiling.

use std::path::PathBuf;
use std::rc::Rc;

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui::{IntoElement, Window, div};

#[derive(Debug, Clone)]
pub enum WebEvent {
    State,
    Started,
    Finished,
    Focused,
    Selection(String),
    Icons { origin: String, links: Vec<(String, String, String)> },
    NewTab { url: String, popup: Option<u64>, background: bool },
    Close,
    Failed(String),
    Blocked(String),
    Crashed,
    Login(crate::plugins::passwords::browser::Capture),
    LoginUser { host: String, user: String },
    LoginField(Option<(String, (f64, f64, f64, f64))>),
    Download { name: String, path: PathBuf, state: DownloadState },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Started,
    Done,
    Failed,
}

pub struct WebView {
    pub id: u64,
}

impl WebView {
    pub fn new() -> (Rc<Self>, UnboundedReceiver<WebEvent>) {
        (Rc::new(Self { id: 0 }), unbounded().1)
    }
    pub fn take_popup(_: u64) -> Option<(Rc<Self>, UnboundedReceiver<WebEvent>)> {
        None
    }
    pub fn load(&self, _: &str) {}
    pub fn reload(&self) {}
    pub fn stop(&self) {}
    pub fn go_back(&self) {}
    pub fn go_forward(&self) {}
    pub fn take_state(&self) {}
    pub fn url(&self) -> String {
        String::new()
    }
    pub fn title(&self) -> String {
        String::new()
    }
    pub fn is_loading(&self) -> bool {
        false
    }
    pub fn progress(&self) -> f64 {
        0.
    }
    pub fn can_go_back(&self) -> bool {
        false
    }
    pub fn can_go_forward(&self) -> bool {
        false
    }
    pub fn eval(&self, _: &str) {}
    pub fn eval_with(&self, _: &str, done: impl FnOnce(Result<String, String>) + 'static) {
        done(Err("unsupported".into()))
    }
    pub fn nav_count(&self) -> u64 {
        0
    }
    pub fn login_still_there(&self, done: impl FnOnce(bool) + 'static) {
        done(false)
    }
    pub fn fill_login(&self, _: &str, _: &str, _: &str) {}
    pub fn snapshot(&self, _: Option<(f64, f64, f64, f64)>, _: PathBuf, done: impl FnOnce(Result<PathBuf, String>) + 'static) {
        done(Err("unsupported".into()))
    }
    pub fn screen_rect(&self, _: (f64, f64, f64, f64)) -> Option<(f64, f64, f64, f64)> {
        None
    }

    pub fn zoom(&self) -> f64 {
        1.
    }
    pub fn set_zoom(&self, _: f64) {}
    pub fn command(&self, _: &str) {}
    pub fn focus(&self) {}
    pub fn release_keyboard(&self) {}
    pub fn close(&self) {}
    pub fn has_keyboard(&self) -> bool {
        false
    }
}

pub fn slot(_: Rc<WebView>) -> impl IntoElement {
    div()
}

pub fn release_keyboard(_: &Window) {}

pub fn apply_settings() {}

pub fn enforce_blocking() {}

pub fn import_cookies(_: &[super::import::Cookie]) -> usize {
    0
}

