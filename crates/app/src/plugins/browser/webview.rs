//! Native side of a browser tab: a `WKWebView` laid over the GPUI window at the tab's bounds
//! (GPUI can't host native views, so the slot paints nothing and moves the view there every
//! frame; `end_frame` hides the views not painted in a frame).
//!
//! * Keyboard: a click in the page makes it the first responder (`Focused` tells the tab to take
//!   GPUI's focus so Fragua's shortcuts still apply); a click anywhere in GPUI gives the keyboard
//!   back (`release_keyboard`, called from the workspace root).
//! * One delegate object per view: navigation and UI delegate, KVO of title / URL / progress,
//!   downloads, and the icon links posted by a script that runs in an isolated content world.
//! * Every view shares one persistent `WKWebsiteDataStore` (cookies, storage) and the compiled
//!   content rule lists (ads, third-party cookies), re-applied live when settings change.
#![allow(unexpected_cfgs)] // objc 0.2 macros

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use block::Block;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::{App, Bounds, IntoElement, Pixels, Styled, Window, canvas};
use objc::runtime::{BOOL, Class, NO, Object, Sel, YES};
use objc::{class, msg_send, sel, sel_impl};

use crate::video_player::{Id, generation, gpui_view, restore_responder};

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

/// What a page tells its tab. Sent on the main thread, read by the tab's task.
#[derive(Debug, Clone)]
pub enum WebEvent {
    /// URL, title, loading, progress or history changed: read them from the view.
    State,
    /// A main-frame navigation started (clears a previous error).
    Started,
    /// The page finished loading.
    Finished,
    /// The page took the keyboard.
    Focused,
    /// The text selected in the page changed (empty: nothing selected).
    Selection(String),
    /// Icon links of the loaded page: (href, sizes, type).
    Icons { origin: String, links: Vec<(String, String, String)> },
    /// Open in another tab: ⌘-click / middle click (`background`), or a popup / target=_blank
    /// whose view is waiting in `take_popup(popup)`.
    NewTab { url: String, popup: Option<u64>, background: bool },
    /// `window.close()`.
    Close,
    /// The page couldn't be loaded.
    Failed(String),
    /// The website blocker refused this page (its URL).
    Blocked(String),
    /// The page's process died (it's reloaded).
    Crashed,
    /// A login form was sent (offered to the password manager once the login goes through).
    Login(crate::plugins::passwords::browser::Capture),
    /// A username was typed in a login form (kept a few minutes for a two-step login).
    LoginUser { host: String, user: String },
    /// A login field got focus (host and its rect in the page, CSS px), or lost it (`None`).
    LoginField(Option<(String, (f64, f64, f64, f64))>),
    Download { name: String, path: PathBuf, state: DownloadState },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Started,
    Done,
    Failed,
}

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

const KVO_KEYS: &[&str] = &["title", "URL", "loading", "estimatedProgress", "canGoBack", "canGoForward"];
const ICON_HANDLER: &str = "fraguaIcons";
const SEL_HANDLER: &str = "fraguaSel";
const LOGIN_HANDLER: &str = "fraguaLogin";
const FIELD_HANDLER: &str = "fraguaLoginField";

/// Posts the username and password of a login form when it's sent (submit, a click on its
/// button, Enter). Runs in Fragua's own content world, so the page can't see or fake it, and
/// keeps its state there (never in the page's storage): the last username typed (also posted
/// without a password, so the app remembers it for a two-step login that changes page) and the
/// password just sent, which `__fgLoginStill` (asked from the same world) compares with the
/// form's to tell whether the login went through. The password never goes back into the page.
const LOGIN_JS: &str = r#"(function(){
if(window.__fgLogin)return;window.__fgLogin=1;
var TXT=/^(text|email|tel|)$/,last='',lastAt=0,lastUser='',sent='';
function vis(i){return !!(i.offsetWidth||i.offsetHeight||i.getClientRects().length);}
function post(o){try{window.webkit.messageHandlers.fraguaLogin.postMessage(JSON.stringify(o));}catch(e){}}
function grab(root){
 root=root||document;
 var pws=[].slice.call(root.querySelectorAll('input[type=password]')).filter(function(i){return i.value&&vis(i);});
 if(!pws.length)return;
 var pw=pws[pws.length-1],ins=[].slice.call((pw.form||root).querySelectorAll('input')),at=ins.indexOf(pws[0]),u='';
 for(var k=at-1;k>=0;k--){var t=(ins[k].getAttribute('type')||'text').toLowerCase();if(TXT.test(t)&&ins[k].value&&vis(ins[k])){u=ins[k].value;break;}}
 if(!u)u=lastUser;
 var key=u+'\n'+pw.value,now=Date.now();
 if(key===last&&now-lastAt<3000)return;
 last=key;lastAt=now;sent=pw.value;
 post({u:u,p:pw.value,h:location.host});
}
window.__fgLoginStill=function(){
 if(!sent)return 'gone';
 return [].slice.call(document.querySelectorAll('input[type=password]')).some(function(i){return i.value===sent&&vis(i);})?'still':'gone';
};
document.addEventListener('submit',function(e){grab(e.target);},true);
document.addEventListener('click',function(e){var b=e.target&&e.target.closest&&e.target.closest('button,input[type=submit],[role=button]');if(b&&!/show|mostrar|ver|eye|toggle/i.test((b.getAttribute('aria-label')||'')+(b.className||'')))grab(b.form||b.closest('form'));},true);
document.addEventListener('keydown',function(e){var t=e.target;if(e.key==='Enter'&&t&&t.tagName==='INPUT')grab(t.form);},true);
document.addEventListener('change',function(e){var t=e.target;if(t&&t.tagName==='INPUT'&&TXT.test((t.getAttribute('type')||'text').toLowerCase())&&/user|mail|login|correo|usuario|ident|account|cuenta/i.test((t.name||'')+' '+(t.id||'')+' '+(t.autocomplete||'')+' '+(t.placeholder||''))&&t.value&&t.value.length<=256){lastUser=t.value;post({u:t.value,h:location.host});}},true);
if(window.top!==window)return;
var USER=/user|mail|login|correo|usuario|ident|account|cuenta|phone|tel/i;
function isLogin(t){
 if(!t||t.tagName!=='INPUT'||!vis(t))return false;
 var ty=(t.getAttribute('type')||'text').toLowerCase();
 if(ty==='password')return (t.autocomplete||'')!=='new-password';
 if(!TXT.test(ty))return false;
 var h=(t.name||'')+' '+(t.id||'')+' '+(t.autocomplete||'')+' '+(t.placeholder||'')+' '+(t.getAttribute('aria-label')||'');
 if(/search|buscar|query|^\s*q\s/i.test(h))return false;
 if(t.form&&[].slice.call(t.form.querySelectorAll('input[type=password]')).some(vis))return true;
 return USER.test(h);
}
var shown=false;
function report(t){
 try{
  if(isLogin(t)){var r=t.getBoundingClientRect();shown=true;window.webkit.messageHandlers.fraguaLoginField.postMessage(JSON.stringify({h:location.host,x:r.left,y:r.top,w:r.width,ht:r.height}));}
  else if(shown){shown=false;window.webkit.messageHandlers.fraguaLoginField.postMessage('{}');}
 }catch(e){}
}
document.addEventListener('focusin',function(e){report(e.target);},true);
document.addEventListener('focusout',function(){setTimeout(function(){var a=document.activeElement;if(!isLogin(a))report(a);},200);},true);
window.addEventListener('scroll',function(){if(shown){shown=false;try{window.webkit.messageHandlers.fraguaLoginField.postMessage('{}');}catch(e){}}},true);
if(document.activeElement&&document.activeElement!==document.body)report(document.activeElement);
})();"#;

/// Body of the async function that fills the login form of the focused field (or the first
/// one) with `u` / `p`, the way typing would (native setter + input/change events, so
/// frameworks notice). Runs in Fragua's content world with the values as arguments (never
/// formatted into source the page could see), and does nothing unless the page is still on
/// host `h` (the one the account was picked for).
const FILL_JS: &str = r#"if(location.host!==h)return 'host';
var TXT=/^(text|email|tel|)$/;
function vis(i){return !!(i.offsetWidth||i.offsetHeight||i.getClientRects().length);}
function set(i,v){var d=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value');i.focus();if(d&&d.set)d.set.call(i,v);else i.value=v;i.dispatchEvent(new Event('input',{bubbles:true}));i.dispatchEvent(new Event('change',{bubbles:true}));}
var a=document.activeElement,root=(a&&a.form)||document;
var pws=[].slice.call(root.querySelectorAll('input[type=password]')).filter(vis);
if(!pws.length&&root!==document){root=document;pws=[].slice.call(document.querySelectorAll('input[type=password]')).filter(vis);}
var pw=pws.length?pws[0]:null,user=null,ins=[].slice.call(root.querySelectorAll('input')).filter(vis);
if(pw){for(var k=ins.indexOf(pw)-1;k>=0;k--){if(TXT.test((ins[k].getAttribute('type')||'text').toLowerCase())){user=ins[k];break;}}}
if(!user&&a&&a.tagName==='INPUT'&&TXT.test((a.getAttribute('type')||'text').toLowerCase()))user=a;
if(user&&u)set(user,u);
if(pw)set(pw,p);
var last=pw||user;if(last)last.focus();
return 'ok';"#;

/// Asked (in Fragua's content world) a few seconds after a login was sent: is its password
/// still in the form? (`LOGIN_JS` keeps it; the page never gets it.)
const STILL_JS: &str = "(typeof window.__fgLoginStill==='function'?window.__fgLoginStill():'gone')";

/// Reports the selected text (debounced) so Claude Code gets it as context.
const SEL_JS: &str = r#"(function(){var t=null,last='';document.addEventListener('selectionchange',function(){clearTimeout(t);t=setTimeout(function(){try{var s=String(window.getSelection()||'');if(s.length>20000)s=s.slice(0,20000);if(s!==last){last=s;window.webkit.messageHandlers.fraguaSel.postMessage(s);}}catch(e){}},250);});})();"#;
/// Fixed id of Fragua's own website data store (cookies, storage), separate from Safari's.
const STORE_UUID: &str = "6A1C7E3F-2B54-4D8A-9E10-F7A6C2B9D401";

const ICONS_JS: &str = r#"(function(){try{if(window.top!==window)return;var l=[].slice.call(document.querySelectorAll('link[rel~="icon"],link[rel="apple-touch-icon"],link[rel="apple-touch-icon-precomposed"]')).map(function(e){return [e.href||'',(e.sizes&&e.sizes.value)||'',e.type||'']});window.webkit.messageHandlers.fraguaIcons.postMessage(JSON.stringify({origin:location.origin,links:l}))}catch(e){}})();"#;

thread_local! {
    static VIEWS: RefCell<Vec<Weak<WebView>>> = const { RefCell::new(Vec::new()) };
    static SINKS: RefCell<HashMap<u64, UnboundedSender<WebEvent>>> = RefCell::new(HashMap::new());
    /// Views with a `State` event not yet read (coalesces KVO bursts).
    static STATE_PENDING: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
    /// Popups created by a page, waiting for their tab.
    static POPUPS: RefCell<HashMap<u64, (Rc<WebView>, UnboundedReceiver<WebEvent>)>> = RefCell::new(HashMap::new());
    /// WKDownload → (owner view id, destination).
    static DOWNLOADS: RefCell<HashMap<usize, (u64, PathBuf)>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
    /// Main-frame navigations started per view (a fill picked before one is dropped).
    static NAVS: RefCell<HashMap<u64, u64>> = RefCell::new(HashMap::new());
    static STORE: Cell<Id> = const { Cell::new(std::ptr::null_mut()) };
    static RULES: RefCell<Rules> = RefCell::new(Rules::default());
}

#[derive(Default)]
struct Rules {
    started: bool,
    /// Lookups / compiles still running.
    pending: u32,
    ads: Option<Id>,
    cookies: Option<Id>,
}

const DBLCLICK_JS: &str = r#"document.addEventListener('dblclick',function(e){var t=e.target;if(t&&t.tagName==='INPUT'&&/^(text|search|email|url|tel|password|number|)$/i.test(t.type||'')){try{t.select();}catch(_){}}},true);"#;

pub(crate) fn ns_string(s: &str) -> Id {
    let bytes = std::ffi::CString::new(s.replace('\0', "")).unwrap_or_default();
    unsafe { msg_send![class!(NSString), stringWithUTF8String: bytes.as_ptr()] }
}

pub(crate) fn rust_string(s: Id) -> String {
    if s.is_null() {
        return String::new();
    }
    unsafe {
        let c: *const std::os::raw::c_char = msg_send![s, UTF8String];
        if c.is_null() { String::new() } else { std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned() }
    }
}

fn url_string(url: Id) -> String {
    if url.is_null() {
        return String::new();
    }
    unsafe { rust_string(msg_send![url, absoluteString]) }
}

/// A script message from the main frame, or from a frame of the same site as the page (a
/// cross-site iframe's login isn't the page's).
fn same_site_frame(message: Id) -> bool {
    use crate::plugins::passwords::vault::{host_of, registrable};
    unsafe {
        let frame: Id = msg_send![message, frameInfo];
        if frame.is_null() {
            return false;
        }
        let main: BOOL = msg_send![frame, isMainFrame];
        if main != NO {
            return true;
        }
        let origin: Id = msg_send![frame, securityOrigin];
        let fhost = if origin.is_null() { String::new() } else { rust_string(msg_send![origin, host]) };
        let wv: Id = msg_send![message, webView];
        let page = if wv.is_null() { String::new() } else { url_string(msg_send![wv, URL]) };
        let (fhost, page) = (host_of(&fhost), host_of(&page));
        !fhost.is_empty() && !page.is_empty() && registrable(&fhost) == registrable(&page)
    }
}

fn send(id: u64, e: WebEvent) {
    SINKS.with(|s| {
        if let Some(tx) = s.borrow().get(&id) {
            let _ = tx.unbounded_send(e);
        }
    });
}

fn mark_state(id: u64) {
    if STATE_PENDING.with(|p| p.borrow_mut().insert(id)) {
        send(id, WebEvent::State);
    }
}

fn web_id(obj: &Object) -> u64 {
    unsafe { *obj.get_ivar::<u64>("web_id") }
}

/// The `WKWebView` subclass: reports taking the keyboard, mouse back / forward buttons.
fn view_class() -> &'static Class {
    const NAME: &str = "FraguaBrowserWebView";
    if let Some(c) = Class::get(NAME) {
        return c;
    }
    extern "C" fn become_first(this: &mut Object, _: Sel) -> BOOL {
        let ok: BOOL = unsafe { msg_send![super(this, class!(WKWebView)), becomeFirstResponder] };
        if ok != NO {
            send(web_id(this), WebEvent::Focused);
        }
        ok
    }
    extern "C" fn other_mouse_down(this: &mut Object, _: Sel, event: Id) {
        let button: isize = unsafe { msg_send![event, buttonNumber] };
        unsafe {
            match button {
                3 => {
                    let _: Id = msg_send![this, goBack];
                }
                4 => {
                    let _: Id = msg_send![this, goForward];
                }
                _ => {
                    let _: () = msg_send![super(this, class!(WKWebView)), otherMouseDown: event];
                }
            }
        }
    }
    let mut decl = objc::declare::ClassDecl::new(NAME, class!(WKWebView)).expect("browser web view class");
    decl.add_ivar::<u64>("web_id");
    unsafe {
        decl.add_method(sel!(becomeFirstResponder), become_first as extern "C" fn(&mut Object, Sel) -> BOOL);
        decl.add_method(sel!(otherMouseDown:), other_mouse_down as extern "C" fn(&mut Object, Sel, Id));
    }
    decl.register()
}

fn call_policy(handler: Id, policy: isize) {
    let h = handler as *mut Block<(isize,), ()>;
    if !h.is_null() {
        unsafe { (*h).call((policy,)) };
    }
}

fn open_externally(url: Id) {
    unsafe {
        let ws: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
        let _: BOOL = msg_send![ws, openURL: url];
    }
}

/// `~/Downloads/<name>`, with " (2)", " (3)"… when taken.
fn download_path(name: &str) -> PathBuf {
    let dir = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp")).join("Downloads");
    let name = name.replace(['/', ':'], "_");
    let name = if name.trim().is_empty() { "descarga".to_string() } else { name };
    let first = dir.join(&name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    (2..10_000).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

fn run_alert(message: Id, buttons: &[&str], field: Option<Id>) -> isize {
    unsafe {
        let alert: Id = msg_send![class!(NSAlert), new];
        let _: () = msg_send![alert, setMessageText: message];
        for b in buttons {
            let _: Id = msg_send![alert, addButtonWithTitle: ns_string(b)];
        }
        if let Some(f) = field {
            let _: () = msg_send![alert, setAccessoryView: f];
            let win: Id = msg_send![alert, window];
            let _: () = msg_send![win, setInitialFirstResponder: f];
        }
        // NSAlertFirstButtonReturn = 1000
        let r: isize = msg_send![alert, runModal];
        let _: () = msg_send![alert, release];
        r - 1000
    }
}

/// Navigation, UI and download delegate, KVO observer and icon message handler of one view.
fn delegate_class() -> &'static Class {
    const NAME: &str = "FraguaBrowserDelegate";
    if let Some(c) = Class::get(NAME) {
        return c;
    }

    extern "C" fn decide_action(this: &Object, _: Sel, _wv: Id, action: Id, handler: Id) {
        let id = web_id(this);
        unsafe {
            let req: Id = msg_send![action, request];
            let url: Id = msg_send![req, URL];
            let s = url_string(url);
            let scheme = s.split(':').next().unwrap_or("").to_ascii_lowercase();
            const INSIDE: &[&str] = &["http", "https", "about", "data", "blob", "file", "javascript", ""];
            if !INSIDE.contains(&scheme.as_str()) {
                open_externally(url);
                return call_policy(handler, 0);
            }
            // Same rules as the website blocker applies to Brave (lists, schedules, locked projects).
            if crate::brave_guard::blocks_url(&s) {
                let frame: Id = msg_send![action, targetFrame];
                let main: BOOL = if frame.is_null() { YES } else { msg_send![frame, isMainFrame] };
                if main != NO {
                    send(id, WebEvent::Blocked(s));
                }
                return call_policy(handler, 0);
            }
            let can_download: BOOL = msg_send![action, respondsToSelector: sel!(shouldPerformDownload)];
            if can_download != NO {
                let dl: BOOL = msg_send![action, shouldPerformDownload];
                if dl != NO {
                    return call_policy(handler, 2);
                }
            }
            // WKNavigationTypeLinkActivated = 0
            let nav_type: isize = msg_send![action, navigationType];
            let flags: usize = msg_send![action, modifierFlags];
            let button: isize = msg_send![action, buttonNumber];
            let cmd = flags & (1 << 20) != 0;
            if nav_type == 0 && (cmd || button == 2) && (scheme == "http" || scheme == "https") {
                send(id, WebEvent::NewTab { url: s, popup: None, background: true });
                return call_policy(handler, 0);
            }
        }
        call_policy(handler, 1)
    }

    extern "C" fn decide_response(_: &Object, _: Sel, _wv: Id, nav_response: Id, handler: Id) {
        unsafe {
            let can_show: BOOL = msg_send![nav_response, canShowMIMEType];
            let main: BOOL = msg_send![nav_response, isForMainFrame];
            let resp: Id = msg_send![nav_response, response];
            let mut attachment = false;
            let is_http: BOOL = msg_send![resp, isKindOfClass: class!(NSHTTPURLResponse)];
            if is_http != NO {
                let cd: Id = msg_send![resp, valueForHTTPHeaderField: ns_string("Content-Disposition")];
                attachment = rust_string(cd).trim_start().to_ascii_lowercase().starts_with("attachment");
            }
            let download = can_show == NO || (main != NO && attachment);
            call_policy(handler, if download { 2 } else { 1 });
        }
    }

    extern "C" fn became_download(this: &Object, _: Sel, _wv: Id, _action_or_response: Id, download: Id) {
        unsafe {
            let _: () = msg_send![download, setDelegate: this as *const Object as Id];
        }
        DOWNLOADS.with(|d| d.borrow_mut().insert(download as usize, (web_id(this), PathBuf::new())));
    }

    extern "C" fn download_destination(_: &Object, _: Sel, download: Id, _response: Id, suggested: Id, handler: Id) {
        let name = rust_string(suggested);
        let path = download_path(&name);
        let owner = DOWNLOADS.with(|d| {
            let mut d = d.borrow_mut();
            let e = d.entry(download as usize).or_insert((0, PathBuf::new()));
            e.1 = path.clone();
            e.0
        });
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        send(owner, WebEvent::Download { name: file_name, path: path.clone(), state: DownloadState::Started });
        unsafe {
            let url: Id = msg_send![class!(NSURL), fileURLWithPath: ns_string(&path.to_string_lossy())];
            let h = handler as *mut Block<(Id,), ()>;
            if !h.is_null() {
                (*h).call((url,));
            }
        }
    }

    extern "C" fn download_finished(_: &Object, _: Sel, download: Id) {
        if let Some((owner, path)) = DOWNLOADS.with(|d| d.borrow_mut().remove(&(download as usize))) {
            unsafe {
                // Bounces the Downloads stack in the Dock, like Safari.
                let center: Id = msg_send![class!(NSDistributedNotificationCenter), defaultCenter];
                let _: () = msg_send![center, postNotificationName: ns_string("com.apple.DownloadFileFinished") object: ns_string(&path.to_string_lossy())];
            }
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            send(owner, WebEvent::Download { name, path, state: DownloadState::Done });
        }
    }

    extern "C" fn download_failed(_: &Object, _: Sel, download: Id, _err: Id, _resume: Id) {
        if let Some((owner, path)) = DOWNLOADS.with(|d| d.borrow_mut().remove(&(download as usize))) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            send(owner, WebEvent::Download { name, path, state: DownloadState::Failed });
        }
    }

    extern "C" fn did_start(this: &Object, _: Sel, _wv: Id, _nav: Id) {
        NAVS.with(|n| *n.borrow_mut().entry(web_id(this)).or_default() += 1);
        send(web_id(this), WebEvent::Started);
        mark_state(web_id(this));
    }

    extern "C" fn did_commit(this: &Object, _: Sel, _wv: Id, _nav: Id) {
        mark_state(web_id(this));
    }

    extern "C" fn did_finish(this: &Object, _: Sel, _wv: Id, _nav: Id) {
        send(web_id(this), WebEvent::Finished);
        mark_state(web_id(this));
    }

    extern "C" fn did_fail(this: &Object, _: Sel, _wv: Id, _nav: Id, error: Id) {
        unsafe {
            let code: isize = msg_send![error, code];
            let domain = rust_string(msg_send![error, domain]);
            // Cancelled (a new navigation started), or interrupted because it became a download.
            let ignored = (domain == "NSURLErrorDomain" && code == -999) || (domain == "WebKitErrorDomain" && (code == 102 || code == 204));
            if !ignored {
                let msg = rust_string(msg_send![error, localizedDescription]);
                send(web_id(this), WebEvent::Failed(msg));
            }
        }
        mark_state(web_id(this));
    }

    extern "C" fn process_died(this: &Object, _: Sel, _wv: Id) {
        send(web_id(this), WebEvent::Crashed);
    }

    extern "C" fn create_web_view(this: &Object, _: Sel, _wv: Id, config: Id, action: Id, _features: Id) -> Id {
        let id = web_id(this);
        let url = unsafe {
            let req: Id = msg_send![action, request];
            url_string(msg_send![req, URL])
        };
        let (view, rx) = WebView::with_config(config);
        let ns = view.view;
        let key = view.id;
        POPUPS.with(|p| p.borrow_mut().insert(key, (view, rx)));
        send(id, WebEvent::NewTab { url, popup: Some(key), background: false });
        ns
    }

    extern "C" fn did_close(this: &Object, _: Sel, _wv: Id) {
        send(web_id(this), WebEvent::Close);
    }

    extern "C" fn alert(_: &Object, _: Sel, _wv: Id, message: Id, _frame: Id, handler: Id) {
        run_alert(message, &["OK"], None);
        let h = handler as *mut Block<(), ()>;
        if !h.is_null() {
            unsafe { (*h).call(()) };
        }
    }

    extern "C" fn confirm(_: &Object, _: Sel, _wv: Id, message: Id, _frame: Id, handler: Id) {
        let r = run_alert(message, &["OK", "Cancelar"], None);
        let h = handler as *mut Block<(BOOL,), ()>;
        if !h.is_null() {
            unsafe { (*h).call((if r == 0 { YES } else { NO },)) };
        }
    }

    extern "C" fn prompt(_: &Object, _: Sel, _wv: Id, message: Id, default: Id, _frame: Id, handler: Id) {
        unsafe {
            let field: Id = msg_send![class!(NSTextField), alloc];
            let field: Id = msg_send![field, initWithFrame: NSRect { x: 0., y: 0., w: 280., h: 24. }];
            if !default.is_null() {
                let _: () = msg_send![field, setStringValue: default];
            }
            let r = run_alert(message, &["OK", "Cancelar"], Some(field));
            let value: Id = if r == 0 { msg_send![field, stringValue] } else { std::ptr::null_mut() };
            let h = handler as *mut Block<(Id,), ()>;
            if !h.is_null() {
                (*h).call((value,));
            }
            let _: () = msg_send![field, release];
        }
    }

    extern "C" fn open_panel(_: &Object, _: Sel, _wv: Id, params: Id, _frame: Id, handler: Id) {
        unsafe {
            let panel: Id = msg_send![class!(NSOpenPanel), openPanel];
            let multi: BOOL = msg_send![params, allowsMultipleSelection];
            let dirs: BOOL = msg_send![params, allowsDirectories];
            let _: () = msg_send![panel, setAllowsMultipleSelection: multi];
            let _: () = msg_send![panel, setCanChooseDirectories: dirs];
            let _: () = msg_send![panel, setCanChooseFiles: YES];
            // NSModalResponseOK = 1
            let r: isize = msg_send![panel, runModal];
            let urls: Id = if r == 1 { msg_send![panel, URLs] } else { std::ptr::null_mut() };
            let h = handler as *mut Block<(Id,), ()>;
            if !h.is_null() {
                (*h).call((urls,));
            }
        }
    }

    extern "C" fn observe(this: &Object, _: Sel, _key: Id, _obj: Id, _change: Id, _ctx: *mut std::ffi::c_void) {
        mark_state(web_id(this));
    }

    extern "C" fn script_message(this: &Object, _: Sel, _ucc: Id, message: Id) {
        let body: Id = unsafe { msg_send![message, body] };
        let is_string: BOOL = if body.is_null() { NO } else { unsafe { msg_send![body, isKindOfClass: class!(NSString)] } };
        if is_string == NO {
            return;
        }
        let text = rust_string(body);
        let name = rust_string(unsafe { msg_send![message, name] });
        if name == SEL_HANDLER {
            send(web_id(this), WebEvent::Selection(text.chars().take(20_000).collect()));
            return;
        }
        if name == FIELD_HANDLER || name == LOGIN_HANDLER {
            if !crate::plugins::enabled(crate::plugins::PASSWORDS) || !same_site_frame(message) {
                return;
            }
        }
        if name == FIELD_HANDLER {
            let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            let n = |k: &str| v[k].as_f64().unwrap_or(0.);
            let field = v["h"].as_str().filter(|h| !h.is_empty()).map(|h| (h.to_string(), (n("x"), n("y"), n("w"), n("ht"))));
            send(web_id(this), WebEvent::LoginField(field));
            return;
        }
        if name == LOGIN_HANDLER {
            if text.len() > 16 * 1024 {
                return;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return };
            let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
            let (user, password, host) = (s("u"), s("p"), s("h"));
            if host.is_empty() {
                return;
            }
            if password.is_empty() {
                // Only a username (first step of a two-step login).
                if !user.is_empty() {
                    send(web_id(this), WebEvent::LoginUser { host, user });
                }
            } else {
                send(web_id(this), WebEvent::Login(crate::plugins::passwords::browser::Capture { username: user, password, host }));
            }
            return;
        }
        if text.len() > 64 * 1024 {
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return };
        let origin = v["origin"].as_str().unwrap_or("").to_string();
        let links = v["links"]
            .as_array()
            .map(|a| {
                a.iter()
                    .take(32)
                    .filter_map(|l| {
                        let s = |i: usize| l.get(i).and_then(|x| x.as_str()).unwrap_or("").to_string();
                        let href = s(0);
                        (!href.is_empty()).then(|| (href, s(1), s(2)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        send(web_id(this), WebEvent::Icons { origin, links });
    }

    let mut decl = objc::declare::ClassDecl::new(NAME, class!(NSObject)).expect("browser delegate class");
    decl.add_ivar::<u64>("web_id");
    for p in ["WKNavigationDelegate", "WKUIDelegate", "WKDownloadDelegate", "WKScriptMessageHandler"] {
        if let Some(p) = objc::runtime::Protocol::get(p) {
            decl.add_protocol(p);
        }
    }
    unsafe {
        decl.add_method(sel!(webView:decidePolicyForNavigationAction:decisionHandler:), decide_action as extern "C" fn(&Object, Sel, Id, Id, Id));
        decl.add_method(sel!(webView:decidePolicyForNavigationResponse:decisionHandler:), decide_response as extern "C" fn(&Object, Sel, Id, Id, Id));
        decl.add_method(sel!(webView:navigationAction:didBecomeDownload:), became_download as extern "C" fn(&Object, Sel, Id, Id, Id));
        decl.add_method(sel!(webView:navigationResponse:didBecomeDownload:), became_download as extern "C" fn(&Object, Sel, Id, Id, Id));
        decl.add_method(sel!(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:), download_destination as extern "C" fn(&Object, Sel, Id, Id, Id, Id));
        decl.add_method(sel!(downloadDidFinish:), download_finished as extern "C" fn(&Object, Sel, Id));
        decl.add_method(sel!(download:didFailWithError:resumeData:), download_failed as extern "C" fn(&Object, Sel, Id, Id, Id));
        decl.add_method(sel!(webView:didStartProvisionalNavigation:), did_start as extern "C" fn(&Object, Sel, Id, Id));
        decl.add_method(sel!(webView:didCommitNavigation:), did_commit as extern "C" fn(&Object, Sel, Id, Id));
        decl.add_method(sel!(webView:didFinishNavigation:), did_finish as extern "C" fn(&Object, Sel, Id, Id));
        decl.add_method(sel!(webView:didFailProvisionalNavigation:withError:), did_fail as extern "C" fn(&Object, Sel, Id, Id, Id));
        decl.add_method(sel!(webView:didFailNavigation:withError:), did_fail as extern "C" fn(&Object, Sel, Id, Id, Id));
        decl.add_method(sel!(webViewWebContentProcessDidTerminate:), process_died as extern "C" fn(&Object, Sel, Id));
        decl.add_method(sel!(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:), create_web_view as extern "C" fn(&Object, Sel, Id, Id, Id, Id) -> Id);
        decl.add_method(sel!(webViewDidClose:), did_close as extern "C" fn(&Object, Sel, Id));
        decl.add_method(sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:), alert as extern "C" fn(&Object, Sel, Id, Id, Id, Id));
        decl.add_method(sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:), confirm as extern "C" fn(&Object, Sel, Id, Id, Id, Id));
        decl.add_method(sel!(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:), prompt as extern "C" fn(&Object, Sel, Id, Id, Id, Id, Id));
        decl.add_method(sel!(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:), open_panel as extern "C" fn(&Object, Sel, Id, Id, Id, Id));
        decl.add_method(sel!(observeValueForKeyPath:ofObject:change:context:), observe as extern "C" fn(&Object, Sel, Id, Id, Id, *mut std::ffi::c_void));
        decl.add_method(sel!(userContentController:didReceiveScriptMessage:), script_message as extern "C" fn(&Object, Sel, Id, Id));
    }
    decl.register()
}

/// Fragua's persistent profile (its own data store when running from the app bundle; the
/// default store otherwise). Created once.
fn data_store() -> Id {
    STORE.with(|s| {
        if !s.get().is_null() {
            return s.get();
        }
        let store: Id = unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let ident: Id = msg_send![bundle, bundleIdentifier];
            let has: BOOL = msg_send![class!(WKWebsiteDataStore), respondsToSelector: sel!(dataStoreForIdentifier:)];
            let st: Id = if !ident.is_null() && has != NO {
                let uuid: Id = msg_send![class!(NSUUID), alloc];
                let uuid: Id = msg_send![uuid, initWithUUIDString: ns_string(STORE_UUID)];
                let st: Id = msg_send![class!(WKWebsiteDataStore), dataStoreForIdentifier: uuid];
                let _: () = msg_send![uuid, release];
                st
            } else {
                std::ptr::null_mut()
            };
            let st: Id = if st.is_null() { msg_send![class!(WKWebsiteDataStore), defaultDataStore] } else { st };
            msg_send![st, retain]
        };
        s.set(store);
        store
    })
}

/// "Version/26.1 Safari/605.1.15", from the installed Safari (sites such as Google sign-in
/// refuse web views that don't look like a browser).
fn user_agent_suffix() -> String {
    thread_local!(static UA: RefCell<Option<String>> = const { RefCell::new(None) });
    UA.with(|u| {
        u.borrow_mut()
            .get_or_insert_with(|| {
                let version = unsafe {
                    let d: Id = msg_send![class!(NSDictionary), dictionaryWithContentsOfFile: ns_string("/Applications/Safari.app/Contents/Info.plist")];
                    if d.is_null() { String::new() } else { rust_string(msg_send![d, objectForKey: ns_string("CFBundleShortVersionString")]) }
                };
                let v = if version.is_empty() { "18.0".to_string() } else { version };
                format!("Version/{v} Safari/605.1.15")
            })
            .clone()
    })
}

fn dev_extras() -> bool {
    crate::plugins::setting(crate::plugins::BROWSER, "dev_extras")
}

pub struct WebView {
    pub id: u64,
    view: Id,
    delegate: Id,
    ucc: Id,
    host: Cell<Id>,
    painted_gen: Cell<u64>,
    last: Cell<Option<(f64, f64, f64, f64)>>,
    hidden: Cell<bool>,
    /// Take the keyboard at the next placement.
    want_focus: Cell<bool>,
    /// Waiting for the content rules before the first load.
    deferred: RefCell<Option<String>>,
    /// `close` ran: the page is gone, nothing more is placed or loaded.
    closed: Cell<bool>,
}

impl WebView {
    /// A new hidden view; its events arrive on the returned channel.
    pub fn new() -> (Rc<Self>, UnboundedReceiver<WebEvent>) {
        let cfg: Id = unsafe { msg_send![class!(WKWebViewConfiguration), new] };
        unsafe {
            let _: () = msg_send![cfg, setWebsiteDataStore: data_store()];
            let _: () = msg_send![cfg, setApplicationNameForUserAgent: ns_string(&user_agent_suffix())];
            let prefs: Id = msg_send![cfg, preferences];
            let fs: BOOL = msg_send![prefs, respondsToSelector: sel!(setElementFullscreenEnabled:)];
            if fs != NO {
                let _: () = msg_send![prefs, setElementFullscreenEnabled: YES];
            }
        }
        let r = Self::with_config(cfg);
        unsafe {
            let _: () = msg_send![cfg, release];
        }
        r
    }

    /// Builds the view on `cfg` (a fresh configuration, or the one WebKit hands a popup: it keeps
    /// the opener link). Gets its own content controller, delegate and observers.
    fn with_config(cfg: Id) -> (Rc<Self>, UnboundedReceiver<WebEvent>) {
        let id = NEXT.with(|n| n.replace(n.get() + 1));
        let (tx, rx) = unbounded();
        SINKS.with(|s| s.borrow_mut().insert(id, tx));
        ensure_rules();
        let (view, delegate, ucc) = unsafe {
            let delegate: Id = msg_send![delegate_class(), new];
            (*delegate).set_ivar("web_id", id);
            let ucc: Id = msg_send![class!(WKUserContentController), new];
            let world: Id = msg_send![class!(WKContentWorld), defaultClientWorld];
            let _: () = msg_send![ucc, addScriptMessageHandler: delegate contentWorld: world name: ns_string(ICON_HANDLER)];
            let _: () = msg_send![ucc, addScriptMessageHandler: delegate contentWorld: world name: ns_string(SEL_HANDLER)];
            // Logins are only watched with the password manager on (tabs opened after turning
            // it on). Login forms can live in frames too (embedded sign-in); messages from
            // frames of another site are dropped (`same_site_frame`).
            if crate::plugins::enabled(crate::plugins::PASSWORDS) {
                let _: () = msg_send![ucc, addScriptMessageHandler: delegate contentWorld: world name: ns_string(LOGIN_HANDLER)];
                let _: () = msg_send![ucc, addScriptMessageHandler: delegate contentWorld: world name: ns_string(FIELD_HANDLER)];
                let script: Id = msg_send![class!(WKUserScript), alloc];
                let script: Id = msg_send![script, initWithSource: ns_string(LOGIN_JS) injectionTime: 1isize forMainFrameOnly: NO inContentWorld: world];
                let _: () = msg_send![ucc, addUserScript: script];
                let _: () = msg_send![script, release];
            }
            let script: Id = msg_send![class!(WKUserScript), alloc];
            let script: Id = msg_send![script, initWithSource: ns_string(SEL_JS) injectionTime: 1isize forMainFrameOnly: YES inContentWorld: world];
            let _: () = msg_send![ucc, addUserScript: script];
            let _: () = msg_send![script, release];
            let script: Id = msg_send![class!(WKUserScript), alloc];
            // WKUserScriptInjectionTimeAtDocumentEnd = 1
            let script: Id = msg_send![script, initWithSource: ns_string(ICONS_JS) injectionTime: 1isize forMainFrameOnly: YES inContentWorld: world];
            let _: () = msg_send![ucc, addUserScript: script];
            let _: () = msg_send![script, release];
            // Double click in a text field selects all of it (like Fragua's own fields).
            let script: Id = msg_send![class!(WKUserScript), alloc];
            let script: Id = msg_send![script, initWithSource: ns_string(DBLCLICK_JS) injectionTime: 1isize forMainFrameOnly: NO inContentWorld: world];
            let _: () = msg_send![ucc, addUserScript: script];
            let _: () = msg_send![script, release];
            let _: () = msg_send![cfg, setUserContentController: ucc];
            let prefs: Id = msg_send![cfg, preferences];
            let dev: Id = msg_send![class!(NSNumber), numberWithBool: if dev_extras() { YES } else { NO }];
            let _: () = msg_send![prefs, setValue: dev forKey: ns_string("developerExtrasEnabled")];

            let view: Id = msg_send![view_class(), alloc];
            let view: Id = msg_send![view, initWithFrame: NSRect { x: 0., y: 0., w: 1., h: 1. } configuration: cfg];
            (*view).set_ivar("web_id", id);
            let _: () = msg_send![view, setNavigationDelegate: delegate];
            let _: () = msg_send![view, setUIDelegate: delegate];
            let _: () = msg_send![view, setAllowsBackForwardNavigationGestures: YES];
            let _: () = msg_send![view, setAllowsMagnification: YES];
            let insp: BOOL = msg_send![view, respondsToSelector: sel!(setInspectable:)];
            if insp != NO {
                let _: () = msg_send![view, setInspectable: YES];
            }
            for k in KVO_KEYS {
                // NSKeyValueObservingOptionNew = 1
                let _: () = msg_send![view, addObserver: delegate forKeyPath: ns_string(k) options: 1usize context: std::ptr::null_mut::<std::ffi::c_void>()];
            }
            let _: () = msg_send![view, setHidden: YES];
            (view, delegate, ucc)
        };
        let w = Rc::new(Self {
            id,
            view,
            delegate,
            ucc,
            host: Cell::new(std::ptr::null_mut()),
            painted_gen: Cell::new(0),
            last: Cell::new(None),
            hidden: Cell::new(true),
            want_focus: Cell::new(false),
            deferred: RefCell::new(None),
            closed: Cell::new(false),
        });
        w.apply_rules();
        VIEWS.with(|l| {
            let mut l = l.borrow_mut();
            l.retain(|v| v.strong_count() > 0);
            l.push(Rc::downgrade(&w));
        });
        (w, rx)
    }

    /// Hands over a popup's view (see `WebEvent::NewTab`).
    pub fn take_popup(key: u64) -> Option<(Rc<Self>, UnboundedReceiver<WebEvent>)> {
        POPUPS.with(|p| p.borrow_mut().remove(&key))
    }

    pub fn load(&self, url: &str) {
        if rules_pending() {
            *self.deferred.borrow_mut() = Some(url.to_string());
            return;
        }
        unsafe {
            let u: Id = msg_send![class!(NSURL), URLWithString: ns_string(url)];
            if u.is_null() {
                send(self.id, WebEvent::Failed(format!("Dirección inválida: {url}")));
                return;
            }
            let req: Id = msg_send![class!(NSURLRequest), requestWithURL: u];
            let _: Id = msg_send![self.view, loadRequest: req];
        }
    }

    fn flush_deferred(&self) {
        let url = self.deferred.borrow_mut().take();
        if let Some(u) = url {
            self.load(&u);
        }
    }

    pub fn reload(&self) {
        let url = self.deferred.borrow().clone();
        if url.is_some() {
            return;
        }
        unsafe {
            let cur: Id = msg_send![self.view, URL];
            let _: Id = if cur.is_null() { std::ptr::null_mut() } else { msg_send![self.view, reload] };
        }
    }

    pub fn stop(&self) {
        unsafe {
            let _: () = msg_send![self.view, stopLoading];
        }
    }

    pub fn go_back(&self) {
        unsafe {
            let _: Id = msg_send![self.view, goBack];
        }
    }

    pub fn go_forward(&self) {
        unsafe {
            let _: Id = msg_send![self.view, goForward];
        }
    }

    /// Clears the coalescing flag before the tab reads the state.
    pub fn take_state(&self) {
        STATE_PENDING.with(|p| p.borrow_mut().remove(&self.id));
    }

    pub fn url(&self) -> String {
        if let Some(u) = self.deferred.borrow().clone() {
            return u;
        }
        unsafe { url_string(msg_send![self.view, URL]) }
    }

    pub fn title(&self) -> String {
        unsafe { rust_string(msg_send![self.view, title]) }
    }

    pub fn is_loading(&self) -> bool {
        let b: BOOL = unsafe { msg_send![self.view, isLoading] };
        b != NO
    }

    pub fn progress(&self) -> f64 {
        unsafe { msg_send![self.view, estimatedProgress] }
    }

    pub fn can_go_back(&self) -> bool {
        let b: BOOL = unsafe { msg_send![self.view, canGoBack] };
        b != NO
    }

    pub fn can_go_forward(&self) -> bool {
        let b: BOOL = unsafe { msg_send![self.view, canGoForward] };
        b != NO
    }

    /// Runs JS in the page (fire and forget).
    pub fn eval(&self, js: &str) {
        unsafe {
            let _: () = msg_send![self.view, evaluateJavaScript: ns_string(js) completionHandler: std::ptr::null_mut::<Object>()];
        }
    }

    /// Runs JS in the page and hands its result to `done`: strings as is, objects / arrays as
    /// JSON, numbers and booleans as text, `undefined` / `null` as "null".
    pub fn eval_with(&self, js: &str, done: impl FnOnce(Result<String, String>) + 'static) {
        let done = RefCell::new(Some(done));
        let handler = block::ConcreteBlock::new(move |result: Id, err: Id| {
            let Some(f) = done.borrow_mut().take() else { return };
            f(if !err.is_null() { Err(js_error(err)) } else { Ok(js_value(result)) });
        })
        .copy();
        unsafe {
            let _: () = msg_send![self.view, evaluateJavaScript: ns_string(js) completionHandler: &*handler];
        }
    }

    /// Main-frame navigations started so far (changes when the page goes elsewhere).
    pub fn nav_count(&self) -> u64 {
        NAVS.with(|n| n.borrow().get(&self.id).copied().unwrap_or(0))
    }

    /// Whether the login sent last in this page still has its password in the form (asked in
    /// Fragua's content world: the page neither sees the question nor the password). `false`
    /// when the page changed or can't answer.
    pub fn login_still_there(&self, done: impl FnOnce(bool) + 'static) {
        let done = RefCell::new(Some(done));
        let handler = block::ConcreteBlock::new(move |result: Id, err: Id| {
            let Some(f) = done.borrow_mut().take() else { return };
            f(err.is_null() && js_value(result) == "still");
        })
        .copy();
        unsafe {
            let world: Id = msg_send![class!(WKContentWorld), defaultClientWorld];
            let _: () = msg_send![self.view, evaluateJavaScript: ns_string(STILL_JS) inFrame: std::ptr::null_mut::<Object>() inContentWorld: world completionHandler: &*handler];
        }
    }

    /// Fills the focused login form of the main frame with `username` / `password`, only while
    /// it's still on `host` (checked in the page, right before writing). Runs in Fragua's content
    /// world with the values as arguments.
    pub fn fill_login(&self, host: &str, username: &str, password: &str) {
        let handler = block::ConcreteBlock::new(|_: Id, _: Id| {}).copy();
        unsafe {
            let args: Id = msg_send![class!(NSMutableDictionary), new];
            for (k, v) in [("h", host), ("u", username), ("p", password)] {
                let _: () = msg_send![args, setObject: ns_string(v) forKey: ns_string(k)];
            }
            let world: Id = msg_send![class!(WKContentWorld), defaultClientWorld];
            let _: () = msg_send![self.view, callAsyncJavaScript: ns_string(FILL_JS) arguments: args inFrame: std::ptr::null_mut::<Object>() inContentWorld: world completionHandler: &*handler];
            let _: () = msg_send![args, release];
        }
    }

    /// Writes a PNG of the visible page (or of `rect`, in page points) to `path`.
    pub fn snapshot(&self, rect: Option<(f64, f64, f64, f64)>, path: PathBuf, done: impl FnOnce(Result<PathBuf, String>) + 'static) {
        let done = RefCell::new(Some(done));
        let handler = block::ConcreteBlock::new(move |image: Id, err: Id| {
            let Some(f) = done.borrow_mut().take() else { return };
            if image.is_null() {
                return f(Err(if err.is_null() { "La página no devolvió imagen.".into() } else { rust_string(unsafe { msg_send![err, localizedDescription] }) }));
            }
            let ok = unsafe {
                let tiff: Id = msg_send![image, TIFFRepresentation];
                let rep: Id = if tiff.is_null() { std::ptr::null_mut() } else { msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff] };
                // NSBitmapImageFileTypePNG = 4
                let png: Id = if rep.is_null() { std::ptr::null_mut() } else { msg_send![rep, representationUsingType: 4usize properties: std::ptr::null_mut::<Object>()] };
                let ok: BOOL = if png.is_null() { NO } else { msg_send![png, writeToFile: ns_string(&path.to_string_lossy()) atomically: YES] };
                ok != NO
            };
            f(if ok { Ok(path.clone()) } else { Err("No se pudo guardar la captura.".into()) });
        })
        .copy();
        unsafe {
            let cfg: Id = msg_send![class!(WKSnapshotConfiguration), new];
            if let Some((x, y, w, h)) = rect {
                let _: () = msg_send![cfg, setRect: NSRect { x, y, w: w.max(1.), h: h.max(1.) }];
            }
            let _: () = msg_send![self.view, takeSnapshotWithConfiguration: cfg completionHandler: &*handler];
            let _: () = msg_send![cfg, release];
        }
    }

    /// A rect of the page (CSS px from the top-left of the viewport) on screen, top-left origin
    /// (like Accessibility frames). `None` while the view isn't in a window.
    pub fn screen_rect(&self, r: (f64, f64, f64, f64)) -> Option<(f64, f64, f64, f64)> {
        unsafe {
            let win: Id = msg_send![self.view, window];
            if win.is_null() {
                return None;
            }
            let zoom: f64 = msg_send![self.view, pageZoom];
            let mag: f64 = msg_send![self.view, magnification];
            let k = zoom * if mag > 0. { mag } else { 1. };
            let (x, y, w, h) = (r.0 * k, r.1 * k, r.2 * k, r.3 * k);
            let b: NSRect = msg_send![self.view, bounds];
            let flipped: BOOL = msg_send![self.view, isFlipped];
            let fy = if flipped != NO { y } else { b.h - y - h };
            let in_win: NSRect = msg_send![self.view, convertRect: NSRect { x, y: fy, w, h } toView: std::ptr::null_mut::<Object>()];
            let s: NSRect = msg_send![win, convertRectToScreen: in_win];
            let screens: Id = msg_send![class!(NSScreen), screens];
            let count: usize = msg_send![screens, count];
            if count == 0 {
                return None;
            }
            let main: Id = msg_send![screens, objectAtIndex: 0usize];
            let mf: NSRect = msg_send![main, frame];
            Some((s.x, mf.h - (s.y + s.h), s.w, s.h))
        }
    }

    pub fn zoom(&self) -> f64 {
        unsafe { msg_send![self.view, pageZoom] }
    }

    pub fn set_zoom(&self, z: f64) {
        unsafe {
            let _: () = msg_send![self.view, setPageZoom: z.clamp(0.3, 3.0)];
        }
    }

    /// Sends an editing action (`copy:`, `paste:`, `selectAll:`, `moveWordLeftAndModifySelection:`…) to
    /// the page.
    pub fn command(&self, selector: &str) {
        unsafe {
            let s = Sel::register(selector);
            let _: BOOL = msg_send![self.view, tryToPerform: s with: std::ptr::null_mut::<Object>()];
        }
    }

    /// Give the page the keyboard (now if it's on screen, else when it's next shown).
    pub fn focus(&self) {
        self.want_focus.set(true);
        if !self.hidden.get() {
            self.take_keyboard();
        }
    }

    fn take_keyboard(&self) {
        self.want_focus.set(false);
        unsafe {
            let window: Id = msg_send![self.view, window];
            if window.is_null() {
                return;
            }
            let fr: Id = msg_send![window, firstResponder];
            if fr != self.view {
                let _: BOOL = msg_send![window, makeFirstResponder: self.view];
            }
        }
    }

    /// The page holds the keyboard: hand it back to GPUI.
    pub fn release_keyboard(&self) {
        self.want_focus.set(false);
        restore_responder(self.host.get(), self.view);
    }

    pub fn has_keyboard(&self) -> bool {
        unsafe {
            let window: Id = msg_send![self.view, window];
            if window.is_null() {
                return false;
            }
            let fr: Id = msg_send![window, firstResponder];
            fr == self.view
        }
    }

    fn apply_rules(&self) {
        let (ads, cookies) = RULES.with(|r| {
            let r = r.borrow();
            (r.ads, r.cookies)
        });
        let s = |k: &str| crate::plugins::setting(crate::plugins::BROWSER, k);
        unsafe {
            let _: () = msg_send![self.ucc, removeAllContentRuleLists];
            if let Some(l) = ads.filter(|_| s("block_ads")) {
                let _: () = msg_send![self.ucc, addContentRuleList: l];
            }
            if let Some(l) = cookies.filter(|_| s("block_third_party_cookies")) {
                let _: () = msg_send![self.ucc, addContentRuleList: l];
            }
        }
    }

    fn set_hidden(&self, hide: bool) {
        if self.hidden.replace(hide) != hide {
            unsafe {
                let _: () = msg_send![self.view, setHidden: if hide { YES } else { NO }];
                if hide {
                    // Hidden, WebKit still takes file drags over its frame: collapse it (the
                    // next `place` restores it).
                    let _: () = msg_send![self.view, setFrame: NSRect { x: 0., y: 0., w: 0., h: 0. }];
                    self.last.set(None);
                }
            }
            if hide {
                restore_responder(self.host.get(), self.view);
            }
        }
    }

    /// Shows the view over `bounds` (window coordinates).
    fn place(&self, window: &Window, bounds: Bounds<Pixels>) {
        if self.closed.get() {
            return;
        }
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
                    restore_responder(self.host.get(), self.view);
                    let _: () = msg_send![self.view, removeFromSuperview];
                }
                // NSWindowAbove = 1
                let _: () = msg_send![content, addSubview: self.view positioned: 1isize relativeTo: host];
                self.host.set(host);
                self.last.set(None);
            }
            let cb: NSRect = msg_send![content, bounds];
            let f = |p: Pixels| f64::from(f32::from(p));
            let (x, y, w, h) = (f(bounds.origin.x), f(bounds.origin.y), f(bounds.size.width).max(1.), f(bounds.size.height).max(1.));
            let flipped: BOOL = msg_send![content, isFlipped];
            let fy = if flipped != NO { y } else { cb.h - y - h };
            let r = (x, fy, w, h);
            if self.last.replace(Some(r)) != Some(r) {
                let _: () = msg_send![self.view, setFrame: NSRect { x: r.0, y: r.1, w: r.2, h: r.3 }];
            }
        }
        self.painted_gen.set(generation());
        self.set_hidden(false);
        if self.want_focus.get() {
            self.take_keyboard();
        }
    }
}

impl WebView {
    /// Closes the page now (tab closed), even if something still holds this view: WebKit
    /// ends its web process right away instead of when the last reference goes.
    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        SINKS.with(|s| s.borrow_mut().remove(&self.id));
        STATE_PENDING.with(|p| p.borrow_mut().remove(&self.id));
        NAVS.with(|n| n.borrow_mut().remove(&self.id));
        self.deferred.borrow_mut().take();
        unsafe {
            for k in KVO_KEYS {
                let _: () = msg_send![self.view, removeObserver: self.delegate forKeyPath: ns_string(k)];
            }
            let _: () = msg_send![self.view, stopLoading];
            let _: () = msg_send![self.view, setNavigationDelegate: std::ptr::null_mut::<Object>()];
            let _: () = msg_send![self.view, setUIDelegate: std::ptr::null_mut::<Object>()];
            let _: () = msg_send![self.ucc, removeAllScriptMessageHandlers];
            let _: () = msg_send![self.ucc, removeAllUserScripts];
            restore_responder(self.host.get(), self.view);
            let _: () = msg_send![self.view, removeFromSuperview];
            // WKWebView's own teardown (what Safari does on closing a tab): the page goes and
            // its web process with it. Private, so only when present.
            let can: BOOL = msg_send![self.view, respondsToSelector: sel!(_close)];
            if can != NO {
                let _: () = msg_send![self.view, _close];
            }
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        self.close();
        unsafe {
            let _: () = msg_send![self.view, release];
            let _: () = msg_send![self.ucc, release];
            let _: () = msg_send![self.delegate, release];
        }
    }
}

/// Empty element filling its parent; the page is shown over it.
pub fn slot(view: Rc<WebView>) -> impl IntoElement {
    canvas(|_, _, _| {}, move |bounds, _, window: &mut Window, _: &mut App| view.place(window, bounds)).size_full()
}

/// Called by `video_player::frame_end` for each window: hides views not painted this frame.
pub fn end_frame(host: Id, suppress: bool, generation: u64) {
    VIEWS.with(|l| {
        for v in l.borrow().iter().filter_map(Weak::upgrade) {
            if v.host.get() == host && (suppress || v.painted_gen.get() != generation) {
                v.set_hidden(true);
            }
        }
    });
}

/// GPUI got a click: if a page of this window holds the keyboard, give it back to GPUI.
pub fn release_keyboard(window: &Window) {
    let Some(host) = gpui_view(window) else { return };
    VIEWS.with(|l| {
        for v in l.borrow().iter().filter_map(Weak::upgrade) {
            if v.host.get() == host {
                v.want_focus.set(false);
                if v.has_keyboard() {
                    restore_responder(host, v.view);
                }
            }
        }
    });
}

/// Settings changed: content rules and the web inspector of every open page.
pub fn apply_settings() {
    ensure_rules();
    let dev = dev_extras();
    VIEWS.with(|l| {
        for v in l.borrow().iter().filter_map(Weak::upgrade) {
            v.apply_rules();
            unsafe {
                let cfg: Id = msg_send![v.view, configuration];
                let prefs: Id = msg_send![cfg, preferences];
                let n: Id = msg_send![class!(NSNumber), numberWithBool: if dev { YES } else { NO }];
                let _: () = msg_send![prefs, setValue: n forKey: ns_string("developerExtrasEnabled")];
            }
        }
    });
}

fn js_error(err: Id) -> String {
    unsafe {
        let info: Id = msg_send![err, userInfo];
        let m: Id = if info.is_null() { std::ptr::null_mut() } else { msg_send![info, objectForKey: ns_string("WKJavaScriptExceptionMessage")] };
        let m = rust_string(m);
        if m.is_empty() { rust_string(msg_send![err, localizedDescription]) } else { m }
    }
}

fn js_value(v: Id) -> String {
    if v.is_null() {
        return "null".into();
    }
    unsafe {
        let is = |c: &Class| -> bool {
            let b: BOOL = msg_send![v, isKindOfClass: c];
            b != NO
        };
        if is(class!(NSString)) {
            return rust_string(v);
        }
        if is(class!(NSNumber)) {
            return rust_string(msg_send![v, stringValue]);
        }
        if is(class!(NSNull)) {
            return "null".into();
        }
        let valid: BOOL = msg_send![class!(NSJSONSerialization), isValidJSONObject: v];
        if valid != NO {
            let data: Id = msg_send![class!(NSJSONSerialization), dataWithJSONObject: v options: 0usize error: std::ptr::null_mut::<Id>()];
            if !data.is_null() {
                let len: usize = msg_send![data, length];
                let bytes: *const u8 = msg_send![data, bytes];
                if !bytes.is_null() {
                    return String::from_utf8_lossy(std::slice::from_raw_parts(bytes, len)).into_owned();
                }
            }
        }
        rust_string(msg_send![v, description])
    }
}

/// The website blocker's rules changed (a schedule started…): pages now blocked are left.
pub fn enforce_blocking() {
    VIEWS.with(|l| {
        for v in l.borrow().iter().filter_map(Weak::upgrade) {
            let url = v.url();
            if crate::brave_guard::blocks_url(&url) {
                v.stop();
                v.load("about:blank");
                send(v.id, WebEvent::Blocked(url));
            }
        }
    });
}

fn rules_pending() -> bool {
    RULES.with(|r| r.borrow().pending > 0)
}

/// Looks up (or compiles, the first time) the rule lists in WebKit's rule store. Loads asked for
/// meanwhile wait (`deferred`) so the first page is already filtered.
fn ensure_rules() {
    let start = RULES.with(|r| {
        let mut r = r.borrow_mut();
        if r.started {
            return false;
        }
        r.started = true;
        r.pending = 2;
        true
    });
    if !start {
        return;
    }
    for (name, json) in [("ads", super::rules::ads_json()), ("cookies", super::rules::third_party_cookies_json())] {
        let ident = super::rules::identifier(name, &json);
        lookup_or_compile(name, ident, json);
    }
}

fn store_rule(name: &'static str, list: Id) {
    RULES.with(|r| {
        let mut r = r.borrow_mut();
        if !list.is_null() {
            let list: Id = unsafe { msg_send![list, retain] };
            match name {
                "ads" => r.ads = Some(list),
                _ => r.cookies = Some(list),
            }
        }
        r.pending = r.pending.saturating_sub(1);
    });
    let done = !rules_pending();
    VIEWS.with(|l| {
        let views: Vec<Rc<WebView>> = l.borrow().iter().filter_map(Weak::upgrade).collect();
        for v in views {
            v.apply_rules();
            if done {
                v.flush_deferred();
            }
        }
    });
}

fn lookup_or_compile(name: &'static str, ident: String, json: String) {
    unsafe {
        let store: Id = msg_send![class!(WKContentRuleListStore), defaultStore];
        if store.is_null() {
            store_rule(name, std::ptr::null_mut());
            return;
        }
        let ident2 = ident.clone();
        let found = block::ConcreteBlock::new(move |list: Id, _err: Id| {
            if !list.is_null() {
                store_rule(name, list);
                return;
            }
            let compiled = block::ConcreteBlock::new(move |list: Id, err: Id| {
                if list.is_null() && !err.is_null() {
                    eprintln!("browser: content rules '{name}' failed: {}", rust_string(msg_send![err, localizedDescription]));
                }
                store_rule(name, list);
            })
            .copy();
            let store: Id = msg_send![class!(WKContentRuleListStore), defaultStore];
            let _: () = msg_send![store, compileContentRuleListForIdentifier: ns_string(&ident2) encodedContentRuleList: ns_string(&json) completionHandler: &*compiled];
        })
        .copy();
        let _: () = msg_send![store, lookUpContentRuleListForIdentifier: ns_string(&ident) completionHandler: &*found];
    }
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    static NSHTTPCookieName: Id;
    static NSHTTPCookieValue: Id;
    static NSHTTPCookieDomain: Id;
    static NSHTTPCookiePath: Id;
    static NSHTTPCookieSecure: Id;
    static NSHTTPCookieExpires: Id;
    static NSHTTPCookieSameSitePolicy: Id;
    static NSHTTPCookieSameSiteLax: Id;
    static NSHTTPCookieSameSiteStrict: Id;
}

/// Puts `cookies` in the browser's (persistent) cookie store; pages already open see them on
/// their next request. Returns how many WebKit accepted.
pub fn import_cookies(cookies: &[super::import::Cookie]) -> usize {
    let mut ok = 0;
    unsafe {
        let store: Id = msg_send![data_store(), httpCookieStore];
        if store.is_null() {
            return 0;
        }
        for c in cookies {
            objc::rc::autoreleasepool(|| {
                let d: Id = msg_send![class!(NSMutableDictionary), dictionary];
                let set = |k: Id, v: Id| {
                    let _: () = msg_send![d, setObject: v forKey: k];
                };
                set(NSHTTPCookieName, ns_string(&c.name));
                set(NSHTTPCookieValue, ns_string(&c.value));
                set(NSHTTPCookieDomain, ns_string(&c.domain));
                set(NSHTTPCookiePath, ns_string(if c.path.is_empty() { "/" } else { &c.path }));
                if c.secure {
                    set(NSHTTPCookieSecure, ns_string("TRUE"));
                }
                if c.http_only {
                    set(ns_string("HttpOnly"), ns_string("TRUE"));
                }
                match c.same_site {
                    1 => set(NSHTTPCookieSameSitePolicy, NSHTTPCookieSameSiteLax),
                    2 => set(NSHTTPCookieSameSitePolicy, NSHTTPCookieSameSiteStrict),
                    _ => {}
                }
                let date: Id = msg_send![class!(NSDate), dateWithTimeIntervalSince1970: c.expires];
                set(NSHTTPCookieExpires, date);
                let cookie: Id = msg_send![class!(NSHTTPCookie), cookieWithProperties: d];
                if !cookie.is_null() {
                    let _: () = msg_send![store, setCookie: cookie completionHandler: std::ptr::null_mut::<Object>()];
                    ok += 1;
                }
            });
        }
    }
    ok
}
