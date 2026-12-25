//! One persistent connection per server for remote projects: a single `ssh … sh` process kept
//! open, with requests sent one at a time over its stdin. Listing a folder or opening a file
//! then costs one network round trip instead of a new SSH handshake (on Windows OpenSSH has no
//! ControlMaster, so every `sftp`/`ssh` call would log in again).
//!
//! Wire format, per request (the remote side is POSIX `sh`, so BusyBox servers work too):
//!
//! ```text
//! ( <command>
//! ) </dev/null 2>"$FRAGUA_ERR"; printf '\n\036%d\n' "$?"; cat "$FRAGUA_ERR"; printf '\n\036\036\n'
//! ```
//!
//! stdout up to the `\036<code>` line is the command's output, then its stderr up to the
//! `\036\036` line. File contents travel as base64, so every line is text.
//!
//! Blocking I/O: call from background threads. A dead link ends the `ssh` process within
//! ~45 s (`ServerAliveInterval`), which surfaces as an error, never a hang.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use base64::Engine;
use workspace_state::SshServer;

use crate::{RemoteEntry, base_options, shell_quote};

/// Files bigger than this aren't opened over the connection.
pub const MAX_READ: u64 = 20 * 1024 * 1024;

const READY: &str = "FRAGUA-READY";

/// How `ssh` authenticates.
#[derive(Clone, Debug, Default)]
pub enum Auth {
    /// Key or ssh-agent only (`BatchMode=yes`): fails fast instead of prompting.
    #[default]
    Batch,
    /// Passwords and passphrases are asked through `SSH_ASKPASS` (Fragua's own helper);
    /// `env` carries what that helper needs.
    Askpass { program: std::path::PathBuf, env: Vec<(String, String)> },
}

impl Auth {
    /// Set up an `ssh` command for this auth: the askpass environment (the `BatchMode`
    /// option comes from [`crate::base_options`]).
    pub fn apply(&self, cmd: &mut Command) {
        cmd.envs(self.env_vars());
    }

    /// The environment [`apply`](Self::apply) sets (empty for [`Auth::Batch`]), for an ssh
    /// started some other way (a terminal).
    pub fn env_vars(&self) -> Vec<(String, String)> {
        let Auth::Askpass { program, env } = self else { return Vec::new() };
        let mut v = vec![("SSH_ASKPASS".to_string(), program.to_string_lossy().into_owned()), ("SSH_ASKPASS_REQUIRE".to_string(), "force".to_string())];
        // Some OpenSSH builds only use askpass when DISPLAY is set.
        if std::env::var_os("DISPLAY").is_none() {
            v.push(("DISPLAY".into(), ":0".into()));
        }
        v.extend(env.iter().cloned());
        v
    }

    /// Every variable [`env_vars`](Self::env_vars) may set (to clear a stale one).
    pub const ENV_KEYS: [&str; 5] = ["SSH_ASKPASS", "SSH_ASKPASS_REQUIRE", "DISPLAY", crate::askpass::TOKEN_ENV, crate::askpass::PORT_ENV];

    pub fn is_batch(&self) -> bool {
        matches!(self, Auth::Batch)
    }
}

#[derive(Debug)]
pub enum ConnectError {
    /// The server wants a password / passphrase and `Auth::Batch` can't give one.
    NeedsPassword(String),
    Other(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::NeedsPassword(m) | ConnectError::Other(m) => f.write_str(m),
        }
    }
}

struct Io {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

pub struct Connection {
    io: Mutex<Option<Io>>,
    child: Mutex<Child>,
    /// ssh's own messages (auth failures, "connection closed").
    stderr: Arc<Mutex<String>>,
}

/// A command's result.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

impl Connection {
    /// Connect to `server`. Returns once the remote shell is ready.
    pub fn open(server: &SshServer, auth: &Auth) -> std::result::Result<Connection, ConnectError> {
        let mut args: Vec<String> = ["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"].map(String::from).to_vec();
        args.extend(base_options(server, matches!(auth, Auth::Batch)));
        args.extend(["-T".into(), "-p".into(), server.port_or_default().to_string(), "--".into(), server.destination(), "exec sh".into()]);
        let mut cmd = Command::new("ssh");
        cmd.args(&args);
        auth.apply(&mut cmd);
        Self::spawn(cmd).map_err(|e| match e {
            ConnectError::Other(m) => ConnectError::Other(crate::ssm::explain(server, &m)),
            e => e,
        })
    }

    /// Start `cmd` (an `ssh … sh`, or a local `sh` in tests) and set up the remote shell.
    pub fn spawn(mut cmd: Command) -> std::result::Result<Connection, ConnectError> {
        let other = |e: std::io::Error| ConnectError::Other(format!("no se pudo ejecutar ssh: {e}"));
        let mut child = crate::os::new_process_group(&mut cmd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(other)?;
        let stdin = child.stdin.take().ok_or_else(|| ConnectError::Other("no stdin".into()))?;
        let stdout = BufReader::new(child.stdout.take().ok_or_else(|| ConnectError::Other("no stdout".into()))?);
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = child.stderr.take() {
            let buf = stderr.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = err.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut b) = buf.lock() {
                        b.push_str(&String::from_utf8_lossy(&chunk[..n]));
                        let len = b.len();
                        if len > 16_000 {
                            b.drain(..len - 16_000);
                        }
                    }
                }
            });
        }
        let conn = Connection { io: Mutex::new(Some(Io { stdin, stdout })), child: Mutex::new(child), stderr };
        conn.handshake()?;
        Ok(conn)
    }

    fn handshake(&self) -> std::result::Result<(), ConnectError> {
        let setup = format!(
            "FRAGUA_ERR=$(mktemp 2>/dev/null || echo \"/tmp/fragua-err-$$\"); export LC_ALL=C; trap 'rm -f \"$FRAGUA_ERR\"' EXIT; cd 2>/dev/null; printf '%s\\n' {READY}\n"
        );
        let mut guard = self.io.lock().map_err(|_| ConnectError::Other("lock".into()))?;
        let io = guard.as_mut().ok_or_else(|| ConnectError::Other("closed".into()))?;
        let sent = io.stdin.write_all(setup.as_bytes()).and_then(|_| io.stdin.flush());
        let mut line = String::new();
        // Login banners / motd may come first on stdout with some setups: skip to the marker.
        loop {
            line.clear();
            match io.stdout.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.trim_end() == READY => return Ok(()),
                Ok(_) => {}
            }
        }
        drop(guard);
        let _ = sent;
        // Give the stderr thread a moment to collect ssh's reason.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let msg = self.ssh_error();
        if msg.contains("Permission denied") || msg.contains("passphrase") || msg.contains("Too many authentication failures") {
            Err(ConnectError::NeedsPassword(msg))
        } else {
            Err(ConnectError::Other(if msg.is_empty() { "la conexión se cerró".into() } else { msg }))
        }
    }

    /// The last meaningful lines ssh printed on stderr.
    fn ssh_error(&self) -> String {
        let s = self.stderr.lock().map(|s| s.clone()).unwrap_or_default();
        let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Warning: Permanently added")).collect();
        lines[lines.len().saturating_sub(3)..].join("\n")
    }

    /// Whether the connection is still usable (false after any transport error).
    pub fn is_open(&self) -> bool {
        self.io.lock().is_ok_and(|g| g.is_some())
    }

    /// Run `script` (POSIX sh) on the server, in a subshell.
    pub fn run(&self, script: &str) -> Result<Reply> {
        let mut guard = self.io.lock().map_err(|_| anyhow::anyhow!("lock"))?;
        let io = guard.as_mut().context("conexión cerrada")?;
        // A subshell: `exit` and `cd` in a request don't touch the session's shell.
        let req = format!("( {script}\n) </dev/null 2>\"$FRAGUA_ERR\"; printf '\\n\\036%d\\n' \"$?\"; cat \"$FRAGUA_ERR\"; printf '\\n\\036\\036\\n'\n");
        match exchange(io, &req) {
            Ok(r) => Ok(r),
            Err(e) => {
                // The stream is out of sync or gone: never reuse it.
                *guard = None;
                drop(guard);
                let why = self.ssh_error();
                bail!("{}", if why.is_empty() { format!("conexión perdida ({e})") } else { why })
            }
        }
    }

    /// Like [`run`](Self::run) but an error when the command fails, with its stderr.
    fn ok(&self, script: &str) -> Result<String> {
        let r = self.run(script)?;
        if r.code != 0 {
            let msg = r.stderr.trim();
            bail!("{}", if msg.is_empty() { format!("falló (código {})", r.code) } else { msg.lines().last().unwrap_or(msg).to_string() });
        }
        Ok(r.stdout)
    }

    /// The login user's home folder.
    pub fn home(&self) -> Result<String> {
        let out = self.ok("printf '%s\\n' \"${HOME:-/}\"")?;
        Ok(out.trim_end_matches('\n').to_string())
    }

    /// Folder contents: folders first, then files, case-insensitive (hidden ones included).
    pub fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>> {
        let out = self.ok(&format!("cd -- {} && {LIST}", shell_quote(dir)))?;
        Ok(parse_list(&out))
    }

    /// Whether `path` is an existing folder.
    pub fn is_dir(&self, path: &str) -> Result<bool> {
        Ok(self.run(&format!("[ -d {} ]", shell_quote(path)))?.code == 0)
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let q = shell_quote(path);
        let out = self.ok(&format!("[ -f {q} ] || {{ echo 'no es un archivo' >&2; exit 1; }}; [ \"$(wc -c < {q})\" -le {MAX_READ} ] || {{ echo 'archivo demasiado grande' >&2; exit 1; }}; base64 < {q}"))?;
        let clean: String = out.chars().filter(|c| !c.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD.decode(clean).context("respuesta inválida del servidor")
    }

    /// Replace `path`'s contents. Decoded into a temp file next to it first, so a dropped
    /// connection never leaves a half-written file; then copied over the original (keeps its
    /// permissions and owner).
    pub fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        let q = shell_quote(path);
        let tmp = shell_quote(&format!("{path}.fragua-tmp"));
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        let mut body = String::with_capacity(b64.len() + b64.len() / 76 + 64);
        for chunk in b64.as_bytes().chunks(76) {
            body.push_str(std::str::from_utf8(chunk).unwrap_or_default());
            body.push('\n');
        }
        // `</dev/null` in the wrapper doesn't affect the here-document, which is the command's own stdin.
        self.ok(&format!("base64 -d > {tmp} <<'FRAGUA_EOF'\n{body}FRAGUA_EOF\n[ $? -eq 0 ] && cat {tmp} > {q}; s=$?; rm -f {tmp}; exit $s"))?;
        Ok(())
    }

    pub fn mkdir(&self, path: &str) -> Result<()> {
        self.ok(&format!("mkdir -p -- {}", shell_quote(path))).map(|_| ())
    }

    pub fn create_file(&self, path: &str) -> Result<()> {
        let q = shell_quote(path);
        self.ok(&format!("[ ! -e {q} ] || {{ echo 'ya existe' >&2; exit 1; }}; : > {q}")).map(|_| ())
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.ok(&format!("mv -- {} {}", shell_quote(from), shell_quote(to))).map(|_| ())
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        let t = path.trim_end_matches('/');
        if t.is_empty() || path == "~" || !path.starts_with('/') {
            bail!("no se borra {path:?}");
        }
        self.ok(&format!("rm -rf -- {}", shell_quote(path))).map(|_| ())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Ok(mut g) = self.io.lock() {
            *g = None; // closes stdin: the remote shell exits
        }
        if let Ok(mut c) = self.child.lock() {
            crate::os::kill_tree(c.id());
            let _ = c.wait();
        }
    }
}

/// Names with a type tag: `d` folder, `f` other, `l` suffix for symlinks. Globs cover hidden
/// files; `[ -e ] || [ -L ]` drops patterns that matched nothing.
const LIST: &str = "for f in .[!.]* ..?* *; do { [ -e \"$f\" ] || [ -L \"$f\" ]; } || continue; if [ -d \"$f\" ]; then t=d; else t=f; fi; [ -L \"$f\" ] && t=\"${t}l\"; printf '%s\\t%s\\n' \"$t\" \"$f\"; done";

pub fn parse_list(out: &str) -> Vec<RemoteEntry> {
    let mut v: Vec<RemoteEntry> = out
        .lines()
        .filter_map(|l| {
            let (t, name) = l.split_once('\t')?;
            if name.is_empty() || name == "." || name == ".." {
                return None;
            }
            Some(RemoteEntry { name: name.to_string(), is_dir: t.starts_with('d'), is_link: t.ends_with('l'), size: 0, perms: String::new(), modified: String::new() })
        })
        .collect();
    v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v
}

/// Send one request and read its reply.
fn exchange(io: &mut Io, req: &str) -> std::io::Result<Reply> {
    io.stdin.write_all(req.as_bytes())?;
    io.stdin.flush()?;
    let eof = || std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof");
    let mut stdout = String::new();
    let mut line = String::new();
    let code = loop {
        line.clear();
        if io.stdout.read_line(&mut line)? == 0 {
            return Err(eof());
        }
        if let Some(rest) = line.strip_prefix('\u{1e}')
            && let Ok(code) = rest.trim_end().parse::<i32>()
        {
            break code;
        }
        stdout.push_str(&line);
    };
    let mut stderr = String::new();
    loop {
        line.clear();
        if io.stdout.read_line(&mut line)? == 0 {
            return Err(eof());
        }
        if line.trim_end() == "\u{1e}\u{1e}" {
            break;
        }
        stderr.push_str(&line);
    }
    // Both parts end with the '\n' the wrapper adds before its marker.
    for s in [&mut stdout, &mut stderr] {
        if s.ends_with('\n') {
            s.pop();
        }
    }
    Ok(Reply { stdout, stderr, code })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_listing() {
        let e = parse_list("f\tb.txt\nd\tsrc\ndl\tcurrent\nfl\tlink.txt\nd\t.git\nf\tA.md\n");
        let names: Vec<&str> = e.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec![".git", "current", "src", "A.md", "b.txt", "link.txt"]);
        assert!(e[1].is_dir && e[1].is_link);
        assert!(!e[5].is_dir && e[5].is_link);
    }

    /// A local `sh` stands in for the server (same protocol). Skipped where there is none.
    fn local() -> Option<(Connection, std::path::PathBuf)> {
        let dir = std::env::temp_dir().join(format!("fragua-conn-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub dir")).ok()?;
        std::fs::write(dir.join("it's.txt"), "hola\n").ok()?;
        std::fs::write(dir.join(".hidden"), "").ok()?;
        let mut cmd = Command::new("sh");
        cmd.current_dir(&dir);
        match Connection::spawn(cmd) {
            Ok(c) => Some((c, dir)),
            Err(e) => {
                eprintln!("no local sh, skipping: {e}");
                None
            }
        }
    }

    /// The path as the shell sees it (Git for Windows' sh uses /c/… paths).
    fn sh_path(c: &Connection, p: &std::path::Path) -> String {
        let s = p.display().to_string().replace('\\', "/");
        if cfg!(windows) { c.ok(&format!("cygpath -u {}", shell_quote(&s))).map(|o| o.trim().to_string()).unwrap_or(s) } else { s }
    }

    #[test]
    fn round_trip_over_a_shell() {
        let Some((c, dir)) = local() else { return };
        let d = sh_path(&c, &dir);
        let names: Vec<String> = c.list(&d).unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["sub dir", ".hidden", "it's.txt"]);
        let f = format!("{d}/it's.txt");
        assert_eq!(c.read(&f).unwrap(), b"hola\n");
        // Binary data and a payload longer than one base64 line.
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 256) as u8).collect();
        c.write(&f, &data).unwrap();
        assert_eq!(c.read(&f).unwrap(), data);
        assert_eq!(std::fs::read(dir.join("it's.txt")).unwrap(), data);
        assert!(!dir.join("it's.txt.fragua-tmp").exists());
        // Errors come back with the command's message and don't break the stream.
        let err = c.list(&format!("{d}/nope")).unwrap_err().to_string();
        assert!(err.contains("nope") || err.contains("No such"), "{err}");
        assert!(c.is_dir(&format!("{d}/sub dir")).unwrap());
        assert!(!c.is_dir(&f).unwrap());
        c.mkdir(&format!("{d}/a/b")).unwrap();
        c.create_file(&format!("{d}/a/b/n.txt")).unwrap();
        assert!(c.create_file(&format!("{d}/a/b/n.txt")).is_err());
        c.rename(&format!("{d}/a/b/n.txt"), &format!("{d}/a/m.txt")).unwrap();
        assert!(dir.join("a/m.txt").exists());
        c.remove(&format!("{d}/a")).unwrap();
        assert!(!dir.join("a").exists());
        assert!(c.remove("/").is_err());
        assert!(!c.home().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Against a real server: `FRAGUA_TEST_SSH_HOST=<alias> cargo test -p ssh_remote -- --ignored`.
    #[test]
    #[ignore]
    fn real_server_listing() {
        let host = std::env::var("FRAGUA_TEST_SSH_HOST").expect("FRAGUA_TEST_SSH_HOST");
        let server = crate::ssh_config::hosts().into_iter().find(|h| h.alias == host).map(|h| h.server()).expect("host in ~/.ssh/config");
        let t = std::time::Instant::now();
        let c = Connection::open(&server, &Auth::Batch).unwrap_or_else(|e| panic!("{e}"));
        let connect = t.elapsed();
        let home = c.home().unwrap();
        let t = std::time::Instant::now();
        let n = c.list(&home).unwrap().len();
        eprintln!("connect {connect:?}, list {} entries of {home} in {:?}", n, t.elapsed());
        for _ in 0..3 {
            let t = std::time::Instant::now();
            c.run("true").unwrap();
            let a = t.elapsed();
            let t = std::time::Instant::now();
            c.list(&home).unwrap();
            eprintln!("true {a:?}, list {:?}", t.elapsed());
        }
    }
}
