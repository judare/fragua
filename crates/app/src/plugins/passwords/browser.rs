//! "Save this password?" for logins in Chromium browsers (Brave, Chrome, Edge, Vivaldi).
//!
//! When a login field gets focus in one of them, a tiny listener is injected into the active
//! tab (JavaScript from Apple Events, like the Brave button). It notes the username and
//! password when the form is sent (submit, a click on its button, Enter) in `sessionStorage`,
//! which survives the page change of a classic login. While the browser is in front the tab is
//! polled (`Tracker`): what's typed is also kept on our side, so a login that sends you to
//! another site (`login.…` → `app.…`, where that `sessionStorage` isn't visible) is offered too.


use serde::Deserialize;

const HOOK_JS: &str = r#"(function(){
if(window.__fgPwHooked)return 'ok';window.__fgPwHooked=1;
var TXT=/^(text|email|tel|)$/;
function vis(i){return !!(i.offsetWidth||i.offsetHeight||i.getClientRects().length);}
function grab(root){
 root=root||document;
 var pws=[].slice.call(root.querySelectorAll('input[type=password]')).filter(function(i){return i.value&&vis(i);});
 if(!pws.length)return;
 var pw=pws[pws.length-1];
 var ins=[].slice.call((pw.form||root).querySelectorAll('input'));
 var at=ins.indexOf(pws[0]),u='';
 for(var k=at-1;k>=0;k--){var t=(ins[k].getAttribute('type')||'text').toLowerCase();if(TXT.test(t)&&ins[k].value&&vis(ins[k])){u=ins[k].value;break;}}
 if(!u){try{u=sessionStorage.getItem('__fgUser')||'';}catch(e){}}
 var r={u:u,p:pw.value,h:location.host,t:Date.now()};
 window.__fgPwOut=r;try{sessionStorage.setItem('__fgPw',JSON.stringify(r));}catch(e){}
}
document.addEventListener('submit',function(e){grab(e.target);},true);
document.addEventListener('click',function(e){var b=e.target&&e.target.closest&&e.target.closest('button,input[type=submit],[role=button]');if(b&&!/show|mostrar|ver|eye|toggle/i.test((b.getAttribute('aria-label')||'')+(b.className||'')))grab(b.form||b.closest('form'));},true);
document.addEventListener('keydown',function(e){var t=e.target;if(e.key==='Enter'&&t&&t.tagName==='INPUT')grab(t.form);},true);
document.addEventListener('change',function(e){var t=e.target;if(t&&t.tagName==='INPUT'&&TXT.test((t.getAttribute('type')||'text').toLowerCase())&&/user|mail|login|correo|usuario|ident|account|cuenta/i.test((t.name||'')+' '+(t.id||'')+' '+(t.autocomplete||'')+' '+(t.placeholder||''))&&t.value){try{sessionStorage.setItem('__fgUser',t.value);}catch(_){}}},true);
return 'ok';})()"#;

/// Runs after `HOOK_JS` (same script): the state of the page as JSON —
/// `h` host, `n` visible password fields, `cur` what's typed in the login form now,
/// `sent` a login the hook saw sent whose password field is gone (then cleared).
const POLL_JS: &str = r#"(function(){
function vis(i){return !!(i.offsetWidth||i.offsetHeight||i.getClientRects().length);}
var TXT=/^(text|email|tel|)$/;
var pws=[].slice.call(document.querySelectorAll('input[type=password]')).filter(vis);
var cur=null,full=pws.filter(function(i){return i.value;});
if(full.length){
 var pw=full[full.length-1],ins=[].slice.call((pw.form||document).querySelectorAll('input')),at=ins.indexOf(full[0]),u='';
 for(var k=at-1;k>=0;k--){var t=(ins[k].getAttribute('type')||'text').toLowerCase();if(TXT.test(t)&&ins[k].value&&vis(ins[k])){u=ins[k].value;break;}}
 if(!u){try{u=sessionStorage.getItem('__fgUser')||'';}catch(e){}}
 cur={u:u,p:pw.value,h:location.host};
}
var r=window.__fgPwOut,s=null,sent=null;try{s=JSON.parse(sessionStorage.getItem('__fgPw')||'null');}catch(e){}
r=r||s;
function clear(){window.__fgPwOut=null;try{sessionStorage.removeItem('__fgPw');sessionStorage.removeItem('__fgUser');}catch(e){}}
if(r&&r.p){
 var age=Date.now()-r.t,still=pws.some(function(i){return i.value===r.p;});
 if(age>600000)clear();
 else if(!still){clear();sent=r;}
 else if(age>45000)clear();
}
return JSON.stringify({h:location.host,n:pws.length,cur:cur,sent:sent});})()"#;

/// A login sent in the page.
#[derive(Clone, Deserialize)]
pub struct Capture {
    #[serde(rename = "u")]
    pub username: String,
    #[serde(rename = "p")]
    pub password: String,
    #[serde(rename = "h")]
    pub host: String,
}

/// Never prints the password.
impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capture").field("username", &self.username).field("password", &"<redacted>").field("host", &self.host).finish()
    }
}

/// Why JavaScript couldn't run (shown on the plugin page).
pub static JS_BLOCKED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn js(app: &str, code: &str) -> Result<String, String> {
    let script = format!("on run argv\n tell application \"{app}\" to return execute active tab of front window javascript (item 1 of argv)\nend run");
    let out = crate::sys::command("osascript").arg("-e").arg(script).arg(code).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        if let Ok(mut b) = JS_BLOCKED.lock()
            && b.as_deref() == Some(app)
        {
            *b = None;
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.to_lowercase().contains("javascript")
            && let Ok(mut b) = JS_BLOCKED.lock()
        {
            *b = Some(app.to_string());
        }
        Err(err)
    }
}

/// Put the listener in the active tab of `app` (no-op when it's there).
pub fn hook(app: &str) {
    let _ = js(app, HOOK_JS);
}

#[derive(Deserialize)]
struct Poll {
    #[serde(default)]
    h: String,
    #[serde(default)]
    n: usize,
    cur: Option<Capture>,
    sent: Option<Capture>,
}

/// Follows the login form of the browser in front, so a login is offered even when the page
/// sends you to another site (`login.example.com` → `app.example.com`): what's typed is kept
/// here, not only in the page, and offered once the browser leaves that site.
#[derive(Default)]
pub struct Tracker {
    pending: Option<(&'static str, Capture, std::time::Instant)>,
    last_line: Option<String>,
}

impl Tracker {
    /// Whether a login was typed and not offered yet (poll often meanwhile).
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Look at the active tab of `app`: a login to offer, if it's time.
    pub fn poll(&mut self, app: &'static str) -> Option<Capture> {
        let code = format!("{HOOK_JS};{POLL_JS}");
        let out = match js(app, &code) {
            Ok(o) => o,
            Err(e) => {
                super::log(&format!("poll {app}: error {e}"));
                return None;
            }
        };
        let r: Poll = serde_json::from_str(&out).ok()?;
        let line = format!("poll {app} host={} pw_fields={} typed={} sent={} pending={}", r.h, r.n, r.cur.is_some(), r.sent.is_some(), self.pending.is_some());
        if self.last_line.as_deref() != Some(line.as_str()) {
            super::log(&line);
            self.last_line = Some(line);
        }
        let ok = |c: &Capture| !c.password.is_empty() && !c.host.is_empty();
        if let Some(s) = r.sent.filter(ok) {
            self.pending = None;
            return Some(s);
        }
        if let Some(c) = r.cur.filter(ok) {
            self.pending = Some((app, c, std::time::Instant::now()));
            return None;
        }
        let (papp, pending, at) = self.pending.as_ref()?;
        if *papp != app {
            return None;
        }
        if at.elapsed() > std::time::Duration::from_secs(600) || r.n > 0 {
            // Stale, or the password field is still there but was emptied.
            self.pending = None;
            return None;
        }
        // No password field any more: on another site, the login went through.
        if !r.h.is_empty() && r.h != pending.host {
            return self.pending.take().map(|(_, c, _)| c);
        }
        None
    }
}
