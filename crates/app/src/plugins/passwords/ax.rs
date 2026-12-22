//! Login fields in any app through the Accessibility API: what's focused (a password field, a
//! username field next to one), where it is on screen, which app / web page it belongs to, and
//! typing into it.
//!
//! * Chromium browsers and Electron apps only build their accessibility tree when asked:
//!   `AXManualAccessibility = true` on the app element (once per process).
//! * The page of a browser field is the `AXURL` of its `AXWebArea` ancestor; AppleScript is the
//!   fallback for the known browsers.
//! * Filling focuses the field (`AXFocused`), selects all (⌘A) and types the text as Unicode
//!   key events, which every app and web framework (React, Vue…) sees as real typing.

#![allow(unexpected_cfgs)] // objc 0.2 macros
#![allow(non_upper_case_globals)]

use std::ffi::c_void;
use std::time::Duration;

use core_foundation::base::{CFRelease, CFRetain, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::{CFString, CFStringRef};
use objc::runtime::Object;
use objc::{class, msg_send, sel, sel_impl};

type AXUIElementRef = *const c_void;
type AXError = i32;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(el: AXUIElementRef, attr: CFStringRef, value: *mut CFTypeRef) -> AXError;
    fn AXUIElementSetAttributeValue(el: AXUIElementRef, attr: CFStringRef, value: CFTypeRef) -> AXError;
    fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, secs: f32) -> AXError;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventKeyboardSetUnicodeString(event: *mut c_void, len: usize, chars: *const u16);
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> bool;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFURLGetTypeID() -> usize;
    fn CFArrayGetCount(a: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFURLGetString(url: CFTypeRef) -> CFStringRef;
}

const kAXValueCGPointType: u32 = 1;
const kAXValueCGSizeType: u32 = 2;

pub fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask for the permission: macOS adds Fragua to the Accessibility list (and shows its own
/// dialog), then the settings pane opens on it.
pub fn open_settings() {
    use core_foundation::dictionary::CFDictionary;
    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let opts = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), CFBoolean::true_value().as_CFType())]);
    if unsafe { AXIsProcessTrustedWithOptions(opts.as_CFTypeRef()) } {
        return;
    }
    crate::sys::detach(crate::sys::command("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"));
}

/// An accessibility element (retained).
pub struct El(AXUIElementRef);

// AXUIElementRef is a CF object, usable from any thread.
unsafe impl Send for El {}
unsafe impl Sync for El {}

impl Clone for El {
    fn clone(&self) -> Self {
        unsafe { CFRetain(self.0) };
        El(self.0)
    }
}

impl Drop for El {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

impl PartialEq for El {
    fn eq(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.0, other.0) }
    }
}

/// An owned CF value from an attribute.
struct Owned(CFTypeRef);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

impl El {
    fn app(pid: i32) -> Option<El> {
        let r = unsafe { AXUIElementCreateApplication(pid) };
        (!r.is_null()).then(|| {
            unsafe { AXUIElementSetMessagingTimeout(r, 0.25) };
            El(r)
        })
    }

    fn raw(&self, name: &str) -> Option<Owned> {
        let key = CFString::new(name);
        let mut v: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(self.0, key.as_concrete_TypeRef(), &mut v) };
        (err == 0 && !v.is_null()).then(|| Owned(v))
    }

    pub fn string(&self, name: &str) -> Option<String> {
        let v = self.raw(name)?;
        unsafe {
            if CFGetTypeID(v.0) == CFStringGetTypeID() {
                let s = CFString::wrap_under_get_rule(v.0 as CFStringRef).to_string();
                return Some(s);
            }
            if CFGetTypeID(v.0) == CFURLGetTypeID() {
                let s = CFURLGetString(v.0);
                return (!s.is_null()).then(|| CFString::wrap_under_get_rule(s).to_string());
            }
        }
        None
    }

    fn element(&self, name: &str) -> Option<El> {
        let v = self.raw(name)?;
        unsafe { CFRetain(v.0) };
        Some(El(v.0))
    }

    fn children(&self) -> Vec<El> {
        let Some(v) = self.raw("AXChildren") else { return Vec::new() };
        unsafe {
            if CFGetTypeID(v.0) != CFArrayGetTypeID() {
                return Vec::new();
            }
            let n = CFArrayGetCount(v.0).min(500);
            (0..n)
                .map(|i| {
                    let e = CFArrayGetValueAtIndex(v.0, i);
                    CFRetain(e);
                    El(e)
                })
                .collect()
        }
    }

    fn parent(&self) -> Option<El> {
        self.element("AXParent")
    }

    pub fn role(&self) -> String {
        self.string("AXRole").unwrap_or_default()
    }

    pub fn subrole(&self) -> String {
        self.string("AXSubrole").unwrap_or_default()
    }

    /// Screen frame (top-left origin of the primary screen, like GPUI): x, y, w, h.
    pub fn frame(&self) -> Option<(f64, f64, f64, f64)> {
        let pos = self.raw("AXPosition")?;
        let size = self.raw("AXSize")?;
        let mut p = [0f64; 2];
        let mut s = [0f64; 2];
        let ok = unsafe { AXValueGetValue(pos.0, kAXValueCGPointType, p.as_mut_ptr() as *mut c_void) && AXValueGetValue(size.0, kAXValueCGSizeType, s.as_mut_ptr() as *mut c_void) };
        ok.then_some((p[0], p[1], s[0], s[1]))
    }

    fn set_bool(&self, name: &str, v: bool) -> bool {
        let key = CFString::new(name);
        let b = if v { CFBoolean::true_value() } else { CFBoolean::false_value() };
        unsafe { AXUIElementSetAttributeValue(self.0, key.as_concrete_TypeRef(), b.as_CFTypeRef()) == 0 }
    }

    pub fn focus(&self) -> bool {
        self.set_bool("AXFocused", true)
    }

    pub fn is_text_field(&self) -> bool {
        matches!(self.role().as_str(), "AXTextField" | "AXComboBox")
    }

    pub fn is_secure(&self) -> bool {
        self.subrole() == "AXSecureTextField"
    }

    /// Everything that names the field: label, placeholder, DOM id…, lowercase.
    fn hints(&self) -> String {
        let mut s = String::new();
        for a in ["AXTitle", "AXDescription", "AXPlaceholderValue", "AXIdentifier", "AXDOMIdentifier", "AXHelp", "AXRoleDescription"] {
            if let Some(v) = self.string(a) {
                s.push_str(&v);
                s.push(' ');
            }
        }
        if let Some(t) = self.element("AXTitleUIElement").and_then(|t| t.string("AXValue").or_else(|| t.string("AXTitle"))) {
            s.push_str(&t);
        }
        s.to_lowercase()
    }

    fn value_empty(&self) -> bool {
        self.string("AXValue").is_none_or(|v| v.trim().is_empty())
    }
}

/// A focused login field and its context.
#[derive(Clone)]
pub struct Field {
    pub el: El,
    /// The username field of the form (the field itself when that's the one focused).
    pub username: Option<El>,
    /// The password field of the form, if it has one on this page.
    pub password: Option<El>,
    pub frame: (f64, f64, f64, f64),
    pub pid: i32,
    pub bundle: String,
    pub app_name: String,
    /// Host of the web page (browsers).
    pub host: Option<String>,
}

/// The app in front: pid, bundle id, name.
pub fn frontmost() -> Option<(i32, String, String)> {
    objc::rc::autoreleasepool(|| unsafe {
        let ws: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: *mut Object = msg_send![ws, frontmostApplication];
        if app.is_null() {
            return None;
        }
        let pid: i32 = msg_send![app, processIdentifier];
        let bundle: *mut Object = msg_send![app, bundleIdentifier];
        let name: *mut Object = msg_send![app, localizedName];
        Some((pid, ns_to_string(bundle), ns_to_string(name)))
    })
}

unsafe fn ns_to_string(ns: *mut Object) -> String {
    if ns.is_null() {
        return String::new();
    }
    let c: *const std::os::raw::c_char = unsafe { msg_send![ns, UTF8String] };
    if c.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(c) }.to_string_lossy().into_owned() }
}

/// Bring the app back to the front (after our panel or the Touch ID dialog took it).
pub fn activate(pid: i32) {
    objc::rc::autoreleasepool(|| unsafe {
        let app: *mut Object = msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid];
        if !app.is_null() {
            // NSApplicationActivateIgnoringOtherApps
            let _: bool = msg_send![app, activateWithOptions: 2usize];
        }
    });
}

pub fn is_browser(bundle: &str) -> bool {
    browser_app_name(bundle).is_some() || bundle.starts_with("org.chromium") || bundle.starts_with("com.operasoftware") || bundle == "org.mozilla.firefox"
}

/// AppleScript name of a browser whose active tab URL can be read.
pub fn browser_app_name(bundle: &str) -> Option<&'static str> {
    Some(match bundle {
        b if b.starts_with("com.brave.Browser") => "Brave Browser",
        "com.google.Chrome" | "com.google.Chrome.beta" => "Google Chrome",
        "com.google.Chrome.canary" => "Google Chrome Canary",
        "com.microsoft.edgemac" => "Microsoft Edge",
        "com.vivaldi.Vivaldi" => "Vivaldi",
        "company.thebrowser.Browser" => "Arc",
        "com.apple.Safari" => "Safari",
        _ => return None,
    })
}

/// Apps where AppleScript can run JavaScript in the page (Chromium family).
pub fn js_browser(bundle: &str) -> Option<&'static str> {
    browser_app_name(bundle).filter(|n| *n != "Safari" && *n != "Arc")
}

fn applescript_url(bundle: &str) -> Option<String> {
    let app = browser_app_name(bundle)?;
    let script = if app == "Safari" { "tell application \"Safari\" to return URL of front document".to_string() } else { format!("tell application \"{app}\" to return URL of active tab of front window") };
    let out = crate::sys::command("osascript").args(["-e", &script]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// Make Chromium / Electron apps expose their web content (once per process).
fn ensure_ax_tree(pid: i32, app: &El) {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static DONE: Mutex<Option<HashSet<i32>>> = Mutex::new(None);
    let mut g = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if g.get_or_insert_with(HashSet::new).insert(pid) {
        app.set_bool("AXManualAccessibility", true);
    }
}

/// Text fields in document order under `root` (bounded walk: big web pages).
fn text_fields(root: &El, budget: &mut usize, out: &mut Vec<El>, depth: usize) {
    if *budget == 0 || depth > 14 {
        return;
    }
    *budget -= 1;
    if root.is_text_field() {
        out.push(root.clone());
        return;
    }
    for c in root.children() {
        text_fields(&c, budget, out, depth + 1);
        if *budget == 0 {
            return;
        }
    }
}

/// The form around `el`: the nearest ancestor (up to a few levels) with more than one text
/// field, as the list of its text fields.
fn form_fields(el: &El) -> Vec<El> {
    let mut cur = el.clone();
    for _ in 0..6 {
        let Some(p) = cur.parent() else { break };
        if matches!(p.role().as_str(), "AXWebArea" | "AXWindow" | "AXApplication") {
            // Whole page / window: still look, but it's the last level.
            let mut v = Vec::new();
            text_fields(&p, &mut 900, &mut v, 0);
            return v;
        }
        let mut v = Vec::new();
        text_fields(&p, &mut 400, &mut v, 0);
        if v.len() >= 2 && v.iter().any(|f| f.is_secure()) {
            return v;
        }
        cur = p;
    }
    Vec::new()
}

const USER_WORDS: [&str; 14] = ["user", "email", "e-mail", "correo", "login", "usuario", "account", "cuenta", "identifier", "username", "phone", "teléfono", "documento", "cédula"];

/// The app in front (not Fragua) and its focused element: cheap, polled.
pub struct Focus {
    pub el: El,
    pub pid: i32,
    pub bundle: String,
    pub app_name: String,
}

pub fn focused() -> Option<Focus> {
    let (pid, bundle, app_name) = frontmost()?;
    if pid == std::process::id() as i32 {
        return None;
    }
    let app = El::app(pid)?;
    ensure_ax_tree(pid, &app);
    let el = app.element("AXFocusedUIElement")?;
    Some(Focus { el, pid, bundle, app_name })
}

/// The focused login field of the app in front, if any.
pub fn focused_field() -> Option<Field> {
    classify(focused()?)
}

/// Is this focused element a login field? (Walks its form: call it when focus changes.)
pub fn classify(f: Focus) -> Option<Field> {
    let Focus { el, pid, bundle, app_name } = f;
    if !el.is_text_field() {
        return None;
    }
    let (username, password) = if el.is_secure() {
        let fields = form_fields(&el);
        let pos = fields.iter().position(|f| *f == el);
        let user = pos.and_then(|i| fields[..i].iter().rev().find(|f| !f.is_secure()).cloned());
        (user, Some(el.clone()))
    } else {
        let fields = form_fields(&el);
        let pos = fields.iter().position(|f| *f == el);
        let pw = pos.and_then(|i| fields[i + 1..].iter().find(|f| f.is_secure()).cloned());
        let hints = el.hints();
        let looks_like_user = USER_WORDS.iter().any(|w| hints.contains(w)) && !hints.contains("search") && !hints.contains("buscar");
        if pw.is_none() && !looks_like_user {
            return None;
        }
        (Some(el.clone()), pw)
    };
    let frame = el.frame()?;
    let host = page_url(&el, &bundle).map(|u| super::vault::host_of(&u)).filter(|h| !h.is_empty());
    Some(Field { el, username, password, frame, pid, bundle, app_name, host })
}

fn page_url(el: &El, bundle: &str) -> Option<String> {
    if !is_browser(bundle) {
        return None;
    }
    let mut cur = el.clone();
    for _ in 0..40 {
        let Some(p) = cur.parent() else { break };
        if p.role() == "AXWebArea" {
            if let Some(u) = p.string("AXURL").filter(|u| u.contains("://")) {
                return Some(u);
            }
            break;
        }
        cur = p;
    }
    applescript_url(bundle)
}

// ---- typing ------------------------------------------------------------------------------------

const KEY_A: u16 = 0;
const KEY_TAB: u16 = 48;
const FLAG_CMD: u64 = 1 << 20;

unsafe fn key(code: u16, flags: u64) {
    unsafe {
        for down in [true, false] {
            let ev = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
            if ev.is_null() {
                return;
            }
            CGEventSetFlags(ev, flags);
            CGEventPost(0, ev);
            CFRelease(ev as CFTypeRef);
        }
    }
}

/// Type `text` into whatever has the keyboard focus.
pub fn type_text(text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    for chunk in units.chunks(16) {
        unsafe {
            for down in [true, false] {
                let ev = CGEventCreateKeyboardEvent(std::ptr::null(), 0, down);
                if ev.is_null() {
                    return;
                }
                CGEventSetFlags(ev, 0);
                CGEventKeyboardSetUnicodeString(ev, chunk.len(), chunk.as_ptr());
                CGEventPost(0, ev);
                CFRelease(ev as CFTypeRef);
            }
        }
        std::thread::sleep(Duration::from_millis(6));
    }
}

/// Replace the content of `el` with `text`.
fn fill_one(el: &El, text: &str) {
    el.focus();
    std::thread::sleep(Duration::from_millis(80));
    if !el.value_empty() || el.is_secure() {
        unsafe { key(KEY_A, FLAG_CMD) };
        std::thread::sleep(Duration::from_millis(30));
    }
    type_text(text);
}

/// Fill the login form of `field` with `username` / `password` (empty: left alone). Runs off
/// the main thread; reactivates the field's app first.
pub fn fill(field: &Field, username: &str, password: &str) {
    activate(field.pid);
    std::thread::sleep(Duration::from_millis(180));
    let user_el = field.username.clone();
    let pw_el = field.password.clone();
    match (user_el, pw_el) {
        (Some(u), Some(p)) => {
            if !username.is_empty() {
                fill_one(&u, username);
                std::thread::sleep(Duration::from_millis(60));
            }
            if !password.is_empty() {
                fill_one(&p, password);
            }
        }
        // Password field alone (username on a previous page).
        (None, Some(p)) => {
            if !password.is_empty() {
                fill_one(&p, password);
            }
        }
        // Username alone (multi-step logins: the password comes on the next page).
        (Some(u), None) => {
            if !username.is_empty() {
                fill_one(&u, username);
            }
        }
        (None, None) => {
            if !username.is_empty() {
                type_text(username);
                unsafe { key(KEY_TAB, 0) };
            }
            type_text(password);
        }
    }
}

// ---- clipboard -------------------------------------------------------------------------------

/// Copy marked as concealed (clipboard managers, including Fragua's, skip it); cleared after
/// `clear_after` unless something else was copied meanwhile.
pub fn copy_concealed(text: &str, clear_after: Duration) {
    let count: isize = objc::rc::autoreleasepool(|| unsafe {
        let pb: *mut Object = msg_send![class!(NSPasteboard), generalPasteboard];
        let _: isize = msg_send![pb, clearContents];
        let s = std::ffi::CString::new(text.replace('\0', "")).unwrap_or_default();
        let ns: *mut Object = msg_send![class!(NSString), stringWithUTF8String: s.as_ptr()];
        let t_text: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c"public.utf8-plain-text".as_ptr()];
        let t_hidden: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c"org.nspasteboard.ConcealedType".as_ptr()];
        let empty: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c"".as_ptr()];
        let _: bool = msg_send![pb, setString: empty forType: t_hidden];
        let _: bool = msg_send![pb, setString: ns forType: t_text];
        msg_send![pb, changeCount]
    });
    std::thread::spawn(move || {
        std::thread::sleep(clear_after);
        objc::rc::autoreleasepool(|| unsafe {
            let pb: *mut Object = msg_send![class!(NSPasteboard), generalPasteboard];
            let now: isize = msg_send![pb, changeCount];
            if now == count {
                let _: isize = msg_send![pb, clearContents];
            }
        });
    });
}
