//! Remote projects (a folder on a server, opened like a local one; see
//! docs/remote-workspace-plan.md): the open SSH connections, shared by the host picker, the
//! file tree and the editor, and the mapping between tree paths (under the project's local
//! mirror) and server paths.
//!
//! Connections are opened lazily and kept for the session. Everything that talks to the server
//! blocks, so it runs on the background executor.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ssh_remote::connection::{Auth, ConnectError, Connection};
use workspace_state::{RemoteRoot, SshServer};

static CONNECTIONS: Mutex<Option<HashMap<String, Arc<Connection>>>> = Mutex::new(None);

fn key(server: &SshServer) -> String {
    format!("{}:{}", server.destination(), server.port_or_default())
}

/// The open connection to `server`, if any (and still alive).
pub fn existing(server: &SshServer) -> Option<Arc<Connection>> {
    let mut g = CONNECTIONS.lock().ok()?;
    let map = g.get_or_insert_with(HashMap::new);
    let k = key(server);
    match map.get(&k) {
        Some(c) if c.is_open() => Some(c.clone()),
        Some(_) => {
            map.remove(&k);
            None
        }
        None => None,
    }
}

/// Connect (or reuse). `password`: answer the server's password prompt with it; without one,
/// a server that wants a password gives [`ConnectError::NeedsPassword`]. Blocking.
pub fn connect(server: &SshServer, password: Option<String>) -> Result<Arc<Connection>, ConnectError> {
    if let Some(c) = existing(server) {
        // Typed in the password box while a connection was open: an ssh terminal wants it.
        if cfg!(windows)
            && let Some(p) = password
        {
            remember_password(server, p);
        }
        return Ok(c);
    }
    // Windows: a password saved earlier (Credential Manager) logs in without asking.
    let saved = password.is_none().then(|| cached_password(server)).flatten();
    let password = password.or(saved.clone());
    let auth = match &password {
        Some(p) => ssh_remote::askpass::serve(p.clone()).map_err(|e| ConnectError::Other(e.to_string()))?,
        None => Auth::Batch,
    };
    let conn = match Connection::open(server, &auth) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            // The saved password no longer works (changed on the server): ask for it again.
            if saved.is_some() && matches!(e, ConnectError::NeedsPassword(_)) {
                forget_password(server);
            }
            return Err(e);
        }
    };
    if let Ok(mut g) = CONNECTIONS.lock() {
        g.get_or_insert_with(HashMap::new).insert(key(server), conn.clone());
    }
    // Windows: no ControlMaster, so every other ssh (terminals, Claude chat…) is a new login.
    // Keep the password that worked for those, and for the next start (see `auth_for`).
    if cfg!(windows)
        && let Some(p) = password
        && saved.is_none()
    {
        remember_password(server, p);
    }
    Ok(conn)
}

/// Windows: server passwords that worked, by server: in memory for this session, and in the
/// Windows Credential Manager (encrypted for this user) for the next. Never in a file of
/// ours, an environment variable or an argument: each ssh gets it through the askpass helper.
/// macOS doesn't need it: ControlMaster reuses the logged-in connection.
static PASSWORDS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

const SECRET_SERVICE: &str = "Fragua SSH";

fn cached_password(server: &SshServer) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let k = key(server);
    let mut g = PASSWORDS.lock().ok()?;
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(p) = map.get(&k) {
        return Some(p.clone());
    }
    let p = crate::sys::secret_get(SECRET_SERVICE, &k).filter(|p| !p.is_empty())?;
    map.insert(k, p.clone());
    Some(p)
}

/// Remember a server's password (this session and the next).
pub fn remember_password(server: &SshServer, password: String) {
    let k = key(server);
    let _ = crate::sys::secret_set(SECRET_SERVICE, &k, &format!("Fragua: contraseña SSH de {k}"), &password);
    if let Ok(mut g) = PASSWORDS.lock() {
        g.get_or_insert_with(HashMap::new).insert(k, password);
    }
}

/// Drop `rejected` if it is still the saved password.
fn forget_password_if(server: &SshServer, rejected: &str) {
    if cached_password(server).as_deref() == Some(rejected) {
        forget_password(server);
    }
}

/// Drop a password the server rejected.
fn forget_password(server: &SshServer) {
    let k = key(server);
    crate::sys::secret_delete(SECRET_SERVICE, &k);
    if let Ok(mut g) = PASSWORDS.lock()
        && let Some(m) = g.as_mut()
    {
        m.remove(&k);
    }
}

/// Servers whose password box was cancelled, and when: ssh processes waiting for it give up.
static DECLINED: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);

pub fn declined(server: &SshServer) {
    if let Ok(mut g) = DECLINED.lock() {
        g.get_or_insert_with(HashMap::new).insert(key(server), std::time::Instant::now());
    }
}

type Requests = (futures::channel::mpsc::UnboundedSender<SshServer>, Option<futures::channel::mpsc::UnboundedReceiver<SshServer>>);
static REQUESTS: Mutex<Option<Requests>> = Mutex::new(None);

fn with_requests<R>(f: impl FnOnce(&mut Requests) -> R) -> Option<R> {
    let mut g = REQUESTS.lock().ok()?;
    let r = g.get_or_insert_with(|| {
        let (tx, rx) = futures::channel::mpsc::unbounded();
        (tx, Some(rx))
    });
    Some(f(r))
}

/// Servers an ssh needs the password of (the window shows the password box). One window at
/// a time holds it: the first that asks; it gives it back ([`return_password_requests`]) when
/// it closes, for the next one.
pub fn password_requests() -> Option<futures::channel::mpsc::UnboundedReceiver<SshServer>> {
    with_requests(|r| r.1.take()).flatten()
}

/// Hand the receiver back (its window is gone), with the request that window couldn't show:
/// the next window that takes it asks for that password.
pub fn return_password_requests(rx: futures::channel::mpsc::UnboundedReceiver<SshServer>, pending: Option<SshServer>) {
    with_requests(|r| {
        if let Some(server) = pending {
            let _ = r.0.unbounded_send(server);
        }
        r.1 = Some(rx);
    });
}

/// Ask a window for `server`'s password. False when no window listens (nobody would answer).
fn request_password(server: &SshServer) -> bool {
    with_requests(|r| r.1.is_none() && r.0.unbounded_send(server.clone()).is_ok()).unwrap_or(false)
}

/// How a new `ssh` process to `server` logs in (terminals, the Claude chat): a password prompt
/// is answered with the saved password, or, when there is none yet (or it was wrong) and
/// `interactive`, by asking the user in Fragua's password box and waiting. Not interactive
/// (automatic reconnects): only the saved password, so a cancelled box doesn't come back on
/// every retry. Keys and the agent work as usual.
pub fn auth_for(server: &SshServer, interactive: bool) -> Auth {
    // macOS: ControlMaster reuses the logged-in connection; nothing to answer.
    if !cfg!(windows) {
        return Auth::Batch;
    }
    let server = server.clone();
    // The answer this ssh got last: forgotten only if the server rejects that same value
    // (another ssh may have saved a newer, right one meanwhile).
    let given: Mutex<Option<String>> = Mutex::new(None);
    let provider: ssh_remote::askpass::Provider = Arc::new(move |prompt: &str| {
        let p = prompt.to_lowercase();
        // Only passwords: key passphrases, host key questions… get no answer.
        if !(p.contains("password") || p.contains("contraseña")) {
            return None;
        }
        let start = std::time::Instant::now();
        let mut given = given.lock().ok()?;
        let retry = given.is_some();
        if let Some(rejected) = given.take() {
            // Asked again: what we answered was wrong.
            forget_password_if(&server, &rejected);
        }
        let answer = |pw: String, given: &mut Option<String>| {
            *given = Some(pw.clone());
            Some(pw)
        };
        if let Some(pw) = cached_password(&server) {
            return answer(pw, &mut given);
        }
        if !interactive {
            return None;
        }
        // Cancelled a moment ago: don't open the box again for every waiting ssh.
        let declined_since = |since: std::time::Instant| DECLINED.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(&key(&server)).copied())).is_some_and(|t| t >= since);
        if !retry && declined_since(start.checked_sub(std::time::Duration::from_secs(60)).unwrap_or(start)) {
            return None;
        }
        // No window to show the box (all closed): fail now instead of waiting for nobody.
        if !request_password(&server) {
            return None;
        }
        while start.elapsed() < ssh_remote::askpass::PROVIDER_LIFETIME {
            if let Some(pw) = cached_password(&server) {
                return answer(pw, &mut given);
            }
            if declined_since(start) {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        None
    });
    ssh_remote::askpass::serve_provider(provider).unwrap_or(Auth::Batch)
}

/// Set `env` (a terminal's) so its `ssh` to `server` logs in with the session's password, if
/// there is one; clears a previous, already used askpass token either way.
/// `interactive`: see [`auth_for`].
pub fn set_askpass_env(server: &SshServer, interactive: bool, env: &mut HashMap<String, String>) {
    for k in Auth::ENV_KEYS {
        env.remove(k);
    }
    env.extend(auth_for(server, interactive).env_vars());
}

/// Connection for a remote project's operation, as an error message when it can't (the user
/// reconnects from the host picker if a password is needed again).
pub fn conn(server: &SshServer) -> Result<Arc<Connection>, String> {
    connect(server, None).map_err(|e| match e {
        ConnectError::NeedsPassword(_) => format!("{}: la conexión se cerró; vuelve a conectar (pide contraseña)", server.name),
        ConnectError::Other(m) => format!("{}: {m}", server.name),
    })
}

/// A tree path of a remote project → the path on the server.
pub fn to_remote(mirror: &Path, remote: &RemoteRoot, local: &Path) -> Option<String> {
    let rel = local.strip_prefix(mirror).ok()?;
    let mut out = remote.path.trim_end_matches('/').to_string();
    for part in rel.components() {
        out.push('/');
        out.push_str(&part.as_os_str().to_string_lossy());
    }
    if out.is_empty() {
        out.push('/');
    }
    Some(out)
}

/// A server path under the project folder → its tree path (links printed by remote tools).
#[allow(dead_code)] // used by the Claude chat integration (claude-chat branch)
pub fn to_local(mirror: &Path, remote: &RemoteRoot, path: &str) -> Option<PathBuf> {
    let base = remote.path.trim_end_matches('/');
    let rel = path.strip_prefix(base)?;
    if !(rel.is_empty() || rel.starts_with('/')) {
        return None;
    }
    let mut p = mirror.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_paths_both_ways() {
        let mirror = PathBuf::from("/state/remote/vps-app");
        let r = RemoteRoot { server: SshServer::default(), path: "/home/dev/app/".into() };
        assert_eq!(to_remote(&mirror, &r, &mirror).as_deref(), Some("/home/dev/app"));
        assert_eq!(to_remote(&mirror, &r, &mirror.join("src").join("main.rs")).as_deref(), Some("/home/dev/app/src/main.rs"));
        assert_eq!(to_remote(&mirror, &r, Path::new("/elsewhere/x")), None);
        assert_eq!(to_local(&mirror, &r, "/home/dev/app/src/main.rs"), Some(mirror.join("src").join("main.rs")));
        assert_eq!(to_local(&mirror, &r, "/home/dev/apple"), None);
        let root = RemoteRoot { server: SshServer::default(), path: "/".into() };
        assert_eq!(to_remote(&mirror, &root, &mirror.join("etc")).as_deref(), Some("/etc"));
        assert_eq!(to_remote(&mirror, &root, &mirror).as_deref(), Some("/"));
    }
}
