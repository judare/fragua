//! Hosts from the user's `~/.ssh/config`, for the "connect to host" picker (like VS Code's
//! Remote-SSH list). Only `Host` aliases are listed; ssh itself applies the rest of the entry
//! (HostName, User, IdentityFile, ProxyJump…) when given the alias, so Fragua doesn't
//! reimplement ssh_config semantics. `Port` is read because Fragua passes `-p` explicitly.

use std::path::{Path, PathBuf};

use workspace_state::SshServer;

/// One `Host` alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigHost {
    pub alias: String,
    /// `HostName`, for display only (ssh resolves it).
    pub hostname: String,
    pub user: String,
    pub port: u16,
}

impl ConfigHost {
    /// A server that connects through the alias (ssh applies the config entry).
    pub fn server(&self) -> SshServer {
        SshServer { id: format!("ssh-config:{}", self.alias), name: self.alias.clone(), host: self.alias.clone(), port: self.port, user: String::new(), identity_file: None, start_dir: String::new(), ssm: None }
    }

    /// "user@hostname" for the picker's hint.
    pub fn detail(&self) -> String {
        match (self.user.is_empty(), self.hostname.is_empty()) {
            (_, true) => String::new(),
            (true, false) => self.hostname.clone(),
            (false, false) => format!("{}@{}", self.user, self.hostname),
        }
    }
}

pub fn config_path() -> PathBuf {
    crate::os::home_dir().join(".ssh").join("config")
}

/// Hosts in `~/.ssh/config` (and files it `Include`s, one level), in file order.
pub fn hosts() -> Vec<ConfigHost> {
    let path = config_path();
    let Ok(text) = std::fs::read_to_string(&path) else { return Vec::new() };
    let mut out = parse(&text);
    for inc in includes(&text, path.parent().unwrap_or(Path::new("."))) {
        if let Ok(t) = std::fs::read_to_string(inc) {
            for h in parse(&t) {
                if !out.iter().any(|o| o.alias == h.alias) {
                    out.push(h);
                }
            }
        }
    }
    out
}

/// `keyword value` or `keyword=value`; keywords are case-insensitive.
fn split(line: &str) -> Option<(String, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let i = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let value = line[i..].trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim();
    Some((line[..i].to_ascii_lowercase(), value.trim_matches('"')))
}

/// Parse `Host` blocks. Patterns (`*`, `?`, `!`) are not connectable hosts and are skipped;
/// a `Host a b` line gives two aliases with the same settings. `Match` blocks end a `Host`.
pub fn parse(text: &str) -> Vec<ConfigHost> {
    let mut out: Vec<ConfigHost> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = split(line) else { continue };
        match key.as_str() {
            "host" => {
                current.clear();
                for alias in value.split_whitespace() {
                    if alias.contains(['*', '?', '!']) || out.iter().any(|h| h.alias == alias) {
                        continue;
                    }
                    current.push(out.len());
                    out.push(ConfigHost { alias: alias.to_string(), hostname: String::new(), user: String::new(), port: 22 });
                }
            }
            "match" => current.clear(),
            // ssh uses the first value it sees for each option.
            "hostname" => current.iter().for_each(|&i| {
                if out[i].hostname.is_empty() {
                    out[i].hostname = value.to_string();
                }
            }),
            "user" => current.iter().for_each(|&i| {
                if out[i].user.is_empty() {
                    out[i].user = value.to_string();
                }
            }),
            "port" => {
                if let Ok(p) = value.parse::<u16>() {
                    current.iter().for_each(|&i| out[i].port = p);
                }
            }
            _ => {}
        }
    }
    out
}

/// Files named by top-level `Include` lines (relative to `~/.ssh`, no globs).
fn includes(text: &str, dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for line in text.lines() {
        if let Some((key, value)) = split(line)
            && key == "include"
        {
            for f in value.split_whitespace().filter(|f| !f.contains(['*', '?'])) {
                let f = f.strip_prefix("~/").map(|r| crate::os::home_dir().join(r)).unwrap_or_else(|| PathBuf::from(f));
                v.push(if f.is_absolute() { f } else { dir.join(f) });
            }
        }
    }
    v
}

/// `user@host:port`, `user@host` or `host` typed in the picker.
pub fn parse_destination(s: &str) -> Option<SshServer> {
    let s = s.trim().trim_start_matches("ssh ").trim();
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    let (user, rest) = match s.rsplit_once('@') {
        Some((u, r)) => (u, r),
        None => ("", s),
    };
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h, p.parse::<u16>().ok()?),
        _ => (rest, 22),
    };
    let ok = |x: &str| x.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if host.is_empty() || !ok(host) || !ok(user) {
        return None;
    }
    let dest = if user.is_empty() { host.to_string() } else { format!("{user}@{host}") };
    Some(SshServer { id: format!("typed:{dest}:{port}"), name: dest, host: host.into(), port, user: user.into(), identity_file: None, start_dir: String::new(), ssm: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "# comment\n\
  Host VpsRJunior\n\
    HostName 203.0.113.7\n\
    Port 2222\n\
    User dev\n\
    IdentityFile ~/.ssh/id_ed25519\n\
\n\
Host VpsPcAriel \n\
    HostName=vps.example.com\n\
    Port 443\n\
\n\
Host *.internal web?\n\
    User ops\n\
Host a b\n\
    User shared\n\
    User ignored\n\
Match host x\n\
    Port 1\n\
Host *\n\
    ServerAliveInterval 30\n";

    #[test]
    fn lists_aliases_with_their_port() {
        let h = parse(CONFIG);
        let names: Vec<&str> = h.iter().map(|x| x.alias.as_str()).collect();
        assert_eq!(names, vec!["VpsRJunior", "VpsPcAriel", "a", "b"]);
        assert_eq!((h[0].port, h[0].detail().as_str()), (2222, "dev@203.0.113.7"));
        assert_eq!((h[1].port, h[1].detail().as_str()), (443, "vps.example.com"));
        assert_eq!((h[2].user.as_str(), h[3].user.as_str()), ("shared", "shared"));
        // The Match block's Port doesn't leak into "b".
        assert_eq!(h[3].port, 22);
        let s = h[0].server();
        assert_eq!((s.destination().as_str(), s.port_or_default()), ("VpsRJunior", 2222));
    }

    #[test]
    fn typed_destinations() {
        let s = parse_destination("dev@10.0.0.5:2222").unwrap();
        assert_eq!((s.user.as_str(), s.host.as_str(), s.port), ("dev", "10.0.0.5", 2222));
        let s = parse_destination("ssh myhost").unwrap();
        assert_eq!((s.destination().as_str(), s.port), ("myhost", 22));
        assert!(parse_destination("").is_none());
        assert!(parse_destination("a b").is_none());
        assert!(parse_destination("x@h;rm -rf").is_none());
        assert!(parse_destination("h:notaport").is_none());
    }
}
