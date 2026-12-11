//! The vault: accounts (title, username, where they apply) in `<state dir>/passwords.json`,
//! passwords in the macOS Keychain (generic passwords, service `fragua-passwords`, account =
//! entry id), never in files.
//!
//! Writes go through `security -i` with the password as hex on stdin, so it never shows up in
//! a process's arguments (`ps`). `/usr/bin/security` owns the items, like the 2FA secrets: no
//! "Fragua wants to use the keychain" prompts after each rebuild of the app.
//!
//! An entry applies to web sites (`sites`: domains, matching subdomains too) and to desktop
//! apps (`apps`: bundle ids like `com.tinyspeck.slackmacgap`).

use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

const SERVICE: &str = "fragua-passwords";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub username: String,
    /// Domains (github.com) it fills on; subdomains included.
    pub sites: Vec<String>,
    /// Bundle ids of desktop apps it fills in.
    pub apps: Vec<String>,
    pub notes: String,
    pub created: i64,
    pub updated: i64,
    pub last_used: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    entries: Vec<Entry>,
    /// Domains where saving is never offered.
    never_save: Vec<String>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn path() -> PathBuf {
    workspace_state::state_dir().join("passwords.json")
}

fn load_file() -> File {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_file(f: &File) -> Result<()> {
    let p = path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(f)?)?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

pub fn load() -> Vec<Entry> {
    let mut v = load_file().entries;
    v.sort_by_key(|e| e.title.to_lowercase());
    v
}

pub fn get(id: &str) -> Option<Entry> {
    load_file().entries.into_iter().find(|e| e.id == id)
}

fn new_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("pw{:x}{:x}", nanos, N.fetch_add(1, Ordering::Relaxed))
}

/// Save (insert or update) an entry; `password: Some` also writes the Keychain. Returns its id.
pub fn upsert(mut e: Entry, password: Option<&str>) -> Result<String> {
    let mut f = load_file();
    let t = now();
    if e.id.is_empty() {
        e.id = new_id();
        e.created = t;
    }
    e.updated = t;
    e.sites = e.sites.iter().filter_map(|s| normalize_site(s)).collect();
    e.sites.dedup();
    e.apps.retain(|a| !a.trim().is_empty());
    if e.title.trim().is_empty() {
        e.title = e.sites.first().cloned().or_else(|| e.apps.first().map(|a| app_short(a))).unwrap_or_else(|| e.username.clone());
    }
    if let Some(pw) = password {
        store_password(&e.id, pw)?;
    }
    match f.entries.iter_mut().find(|x| x.id == e.id) {
        Some(x) => *x = e.clone(),
        None => f.entries.push(e.clone()),
    }
    save_file(&f)?;
    Ok(e.id)
}

/// Add many new entries at once (imports): one Keychain session, one write of the file.
pub fn insert_many(items: Vec<(Entry, String)>) -> Result<usize> {
    if items.is_empty() {
        return Ok(0);
    }
    let mut f = load_file();
    let t = now();
    let mut lines = String::new();
    let mut added = Vec::new();
    for (mut e, pw) in items {
        e.id = new_id();
        e.created = t;
        e.updated = t;
        e.sites = e.sites.iter().filter_map(|s| normalize_site(s)).collect();
        e.sites.dedup();
        lines.push_str(&format!("add-generic-password -U -s {SERVICE} -a {} -l Fragua-password {}\n", e.id, pw_arg(&pw)));
        added.push(e);
    }
    run_security(&lines)?;
    let n = added.len();
    f.entries.extend(added);
    save_file(&f)?;
    Ok(n)
}

pub fn delete(id: &str) -> Result<()> {
    let mut f = load_file();
    f.entries.retain(|e| e.id != id);
    save_file(&f)?;
    let _ = crate::sys::command("/usr/bin/security").args(["delete-generic-password", "-s", SERVICE, "-a", id]).stdin(Stdio::null()).output();
    Ok(())
}

pub fn touch(id: &str) {
    let mut f = load_file();
    if let Some(e) = f.entries.iter_mut().find(|e| e.id == id) {
        e.last_used = now();
        let _ = save_file(&f);
    }
}

pub fn never_save(domain: &str) -> bool {
    let d = domain.to_ascii_lowercase();
    load_file().never_save.iter().any(|n| d == *n || d.ends_with(&format!(".{n}")))
}

pub fn add_never_save(domain: &str) {
    let mut f = load_file();
    let d = registrable(domain);
    if !d.is_empty() && !f.never_save.contains(&d) {
        f.never_save.push(d);
        let _ = save_file(&f);
    }
}

pub fn never_save_list() -> Vec<String> {
    load_file().never_save
}

pub fn clear_never_save() {
    let mut f = load_file();
    f.never_save.clear();
    let _ = save_file(&f);
}

// ---- Keychain --------------------------------------------------------------------------------

/// The password argument of `add-generic-password`: hex data (`-w ""` when empty).
fn pw_arg(s: &str) -> String {
    if s.is_empty() {
        return "-w \"\"".into();
    }
    format!("-X {}", s.bytes().map(|b| format!("{b:02x}")).collect::<String>())
}

fn store_password(id: &str, pw: &str) -> Result<()> {
    // The id is ours ([a-z0-9]), so the command line needs no quoting.
    debug_assert!(id.chars().all(|c| c.is_ascii_alphanumeric()));
    run_security(&format!("add-generic-password -U -s {SERVICE} -a {id} -l Fragua-password {}\n", pw_arg(pw)))
}

/// Run `security -i` commands from stdin (secrets never in argv).
fn run_security(lines: &str) -> Result<()> {
    let mut child = crate::sys::command("/usr/bin/security").arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().context("No se pudo ejecutar security")?;
    child.stdin.take().context("stdin")?.write_all(lines.as_bytes())?;
    let out = child.wait_with_output()?;
    let err = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() || err.contains("rror") {
        bail!("Llavero: {}", err.trim());
    }
    Ok(())
}

/// The password from the Keychain. Callers ask for Touch ID first (`auth`).
pub fn password(id: &str) -> Result<String> {
    let out = crate::sys::command("/usr/bin/security").args(["find-generic-password", "-s", SERVICE, "-a", id, "-w"]).stdin(Stdio::null()).output().context("No se pudo ejecutar security")?;
    if !out.status.success() {
        bail!("La contraseña no está en el Llavero");
    }
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if s.ends_with('\n') {
        s.pop();
    }
    // `security -w` prints non-ASCII passwords as hex.
    if !s.is_empty() && s.len() % 2 == 0 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes: Option<Vec<u8>> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect();
        if let Some(b) = bytes
            && let Ok(t) = String::from_utf8(b)
            && t.chars().any(|c| !c.is_ascii())
        {
            return Ok(t);
        }
    }
    Ok(s)
}

// ---- matching --------------------------------------------------------------------------------

/// Host of a URL (or the text itself when it's already a host), lowercase, without `www.`.
pub fn host_of(url: &str) -> String {
    let rest = url.trim().split_once("://").map_or(url.trim(), |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
    host.strip_prefix("www.").map(str::to_string).unwrap_or(host)
}

fn normalize_site(s: &str) -> Option<String> {
    let h = host_of(s);
    (!h.is_empty() && h.contains(['.', ':']) || h == "localhost").then_some(h)
}

/// Shared hosting: every subdomain is someone else's site (`alice.github.io` isn't
/// `bob.github.io`), so these work like public suffixes.
const SHARED_HOSTS: &[&str] = &[
    "github.io",
    "gitlab.io",
    "vercel.app",
    "netlify.app",
    "herokuapp.com",
    "pages.dev",
    "workers.dev",
    "web.app",
    "firebaseapp.com",
    "azurewebsites.net",
    "cloudfront.net",
    "appspot.com",
    "onrender.com",
    "fly.dev",
    "glitch.me",
    "blogspot.com",
    "s3.amazonaws.com",
];

/// The shared-hosting suffix `h` is on or is (see `SHARED_HOSTS`).
fn shared_suffix(h: &str) -> Option<&'static str> {
    SHARED_HOSTS.iter().copied().find(|s| h == *s || h.strip_suffix(s).is_some_and(|r| r.ends_with('.')))
}

/// The domain a login belongs to: `accounts.google.com` → `google.com`, `x.co.uk` → `x.co.uk`,
/// `a.alice.github.io` → `alice.github.io` (shared hosting: one site per subdomain).
pub fn registrable(host: &str) -> String {
    let h = host_of(host);
    if h.parse::<std::net::IpAddr>().is_ok() || !h.contains('.') {
        return h;
    }
    if let Some(suffix) = shared_suffix(&h) {
        let Some(rest) = h.strip_suffix(suffix).and_then(|r| r.strip_suffix('.')) else { return h };
        let label = rest.rsplit('.').next().unwrap_or(rest);
        return format!("{label}.{suffix}");
    }
    let parts: Vec<&str> = h.split('.').collect();
    let n = parts.len();
    let two_level = n >= 3 && matches!(parts[n - 2], "co" | "com" | "net" | "org" | "gov" | "edu" | "gob" | "ac") && parts[n - 1].len() == 2;
    let keep = if two_level { 3 } else { 2 };
    parts[n.saturating_sub(keep)..].join(".")
}

/// Does `entry` apply to this page host / app bundle id?
pub fn applies(e: &Entry, host: Option<&str>, bundle: Option<&str>) -> bool {
    if let Some(h) = host.map(host_of).filter(|h| !h.is_empty()) {
        let reg = registrable(&h);
        return e.sites.iter().any(|s| {
            let s = host_of(s);
            if s.is_empty() {
                return false;
            }
            // On shared hosting only the site itself (a bare `github.io` matches nothing else).
            if shared_suffix(&h).is_some() || shared_suffix(&s).is_some() {
                return h == s || (shared_suffix(&s) != Some(s.as_str()) && h.ends_with(&format!(".{s}")) && registrable(&s) == reg);
            }
            h == s || h.ends_with(&format!(".{s}")) || registrable(&s) == reg
        });
    }
    bundle.is_some_and(|b| e.apps.iter().any(|a| a.eq_ignore_ascii_case(b)))
}

/// Entries for a context, most recently used first.
pub fn matching(host: Option<&str>, bundle: Option<&str>) -> Vec<Entry> {
    let mut v: Vec<Entry> = load().into_iter().filter(|e| applies(e, host, bundle)).collect();
    v.sort_by(|a, b| b.last_used.cmp(&a.last_used).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));
    v
}

/// Free-text search over title, username, sites and apps.
pub fn search(entries: &[Entry], q: &str) -> Vec<Entry> {
    let q = q.trim().to_lowercase();
    entries
        .iter()
        .filter(|e| q.is_empty() || [&e.title, &e.username, &e.notes].iter().any(|s| s.to_lowercase().contains(&q)) || e.sites.iter().chain(&e.apps).any(|s| s.to_lowercase().contains(&q)))
        .cloned()
        .collect()
}

/// `com.tinyspeck.slackmacgap` → `slackmacgap`.
pub fn app_short(bundle: &str) -> String {
    bundle.rsplit('.').next().unwrap_or(bundle).to_string()
}

/// A random password: 20 chars from letters, digits and a few symbols, in groups of 5 without
/// look-alikes, with at least one of each kind.
pub fn generate() -> String {
    const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const DIGIT: &[u8] = b"23456789";
    let mut bytes = [0u8; 64];
    let _ = getrandom(&mut bytes);
    loop {
        let all: Vec<u8> = [LOWER, UPPER, DIGIT].concat();
        let mut s = String::new();
        for (i, b) in bytes.iter().take(20).enumerate() {
            if i > 0 && i % 5 == 0 {
                s.push('-');
            } else {
                s.push(all[*b as usize % all.len()] as char);
            }
        }
        let ok = s.bytes().any(|c| LOWER.contains(&c)) && s.bytes().any(|c| UPPER.contains(&c)) && s.bytes().any(|c| DIGIT.contains(&c));
        if ok {
            return s;
        }
        let _ = getrandom(&mut bytes);
    }
}

fn getrandom(buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_domains() {
        assert_eq!(host_of("https://www.GitHub.com/login?x=1"), "github.com");
        assert_eq!(host_of("http://user@localhost:3000/a"), "localhost");
        assert_eq!(registrable("accounts.google.com"), "google.com");
        assert_eq!(registrable("app.bemovil.com.co"), "bemovil.com.co");
        assert_eq!(registrable("127.0.0.1"), "127.0.0.1");
    }

    #[test]
    fn applies_by_site_and_app() {
        let e = Entry { sites: vec!["google.com".into()], apps: vec!["com.tinyspeck.slackmacgap".into()], ..Default::default() };
        assert!(applies(&e, Some("https://accounts.google.com/signin"), None));
        assert!(!applies(&e, Some("https://evilgoogle.com"), None));
        assert!(applies(&e, None, Some("com.tinyspeck.slackmacgap")));
        assert!(!applies(&e, None, Some("com.apple.Terminal")));
    }

    #[test]
    fn shared_hosting_is_one_site_per_subdomain() {
        assert_eq!(registrable("victim.github.io"), "victim.github.io");
        assert_eq!(registrable("docs.victim.github.io"), "victim.github.io");
        assert_eq!(registrable("bucket.s3.amazonaws.com"), "bucket.s3.amazonaws.com");
        assert_eq!(registrable("github.io"), "github.io");
        assert_eq!(registrable("mygithub.io"), "mygithub.io");
        let victim = Entry { sites: vec!["victim.github.io".into()], ..Default::default() };
        assert!(applies(&victim, Some("https://victim.github.io/login"), None));
        assert!(applies(&victim, Some("https://docs.victim.github.io/"), None));
        assert!(!applies(&victim, Some("https://evil.github.io/login"), None));
        assert!(!applies(&victim, Some("https://github.io/"), None));
        for (site, evil) in [("app.vercel.app", "evil.vercel.app"), ("x.herokuapp.com", "y.herokuapp.com"), ("a.pages.dev", "b.pages.dev"), ("me.blogspot.com", "you.blogspot.com")] {
            let e = Entry { sites: vec![site.into()], ..Default::default() };
            assert!(applies(&e, Some(site), None), "{site}");
            assert!(!applies(&e, Some(evil), None), "{evil} got {site}");
        }
        // A bare suffix saved as a site matches no one's subdomain.
        let bare = Entry { sites: vec!["github.io".into()], ..Default::default() };
        assert!(!applies(&bare, Some("evil.github.io"), None));
        assert!(applies(&bare, Some("github.io"), None));
        // Ordinary sites keep matching their subdomains.
        let g = Entry { sites: vec!["github.com".into()], ..Default::default() };
        assert!(applies(&g, Some("gist.github.com"), None));
    }

    #[test]
    fn generated_passwords() {
        let p = generate();
        assert_eq!(p.len(), 20);
        assert_eq!(p.matches('-').count(), 3);
        assert_ne!(p, generate());
    }
}
