//! Fragua's own OAuth for MCP servers (the MCP authorization spec): a 401 points at the
//! server's protected-resource metadata, that at its authorization server; Fragua registers
//! itself there (dynamic client registration, loopback redirect), signs in with PKCE in the
//! browser and keeps the tokens per account (project + server), encrypted, refreshing them when they expire.
//! Refreshes are serialized across processes (every Claude session runs its own proxy).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const KEY_SERVICE: &str = "Fragua MCP";
const KEY_ACCOUNT: &str = "token-key";

/// The server wants a (new) sign-in: the user has to connect it in Fragua.
#[derive(Debug)]
pub struct AuthError(pub String);

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AuthError {}

pub fn needs_login(what: &str) -> anyhow::Error {
    AuthError(what.to_string()).into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Tokens {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    auth_method: Option<String>,
    token_endpoint: String,
    #[serde(default)]
    resource: Option<String>,
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    /// Unix seconds; `None` when the server didn't say.
    #[serde(default)]
    expires_at: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Tokens {
    fn expired(&self) -> bool {
        self.expires_at.is_some_and(|e| now() + 60 >= e)
    }
}

fn rand_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; n];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes)).is_ok() {
        return bytes;
    }
    // No /dev/urandom (Windows): the std hasher's random keys.
    use std::hash::{BuildHasher, Hasher};
    for chunk in bytes.chunks_mut(8) {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        let v = h.finish().to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
    bytes
}

fn random_string(n: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    rand_bytes(n).iter().map(|b| CHARS[*b as usize % CHARS.len()] as char).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

static KEY: Mutex<Option<[u8; 16]>> = Mutex::new(None);

/// The token files' key (in the Keychain), created on first use when `create`.
fn key(create: bool) -> Option<[u8; 16]> {
    let mut k = KEY.lock().unwrap();
    if let Some(k) = *k {
        return Some(k);
    }
    let parse = |s: &str| -> Option<[u8; 16]> {
        let v: Vec<u8> = (0..s.len()).step_by(2).filter_map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect();
        v.try_into().ok()
    };
    let found = crate::sys::secret_get(KEY_SERVICE, KEY_ACCOUNT).and_then(|s| parse(&s));
    let found = found.or_else(|| {
        if !create {
            return None;
        }
        let fresh = hex(&rand_bytes(16));
        crate::sys::secret_set(KEY_SERVICE, KEY_ACCOUNT, "Fragua MCP (tokens)", &fresh).ok()?;
        parse(&fresh)
    });
    *k = found;
    found
}

fn token_file(account: &str) -> PathBuf {
    super::tokens_dir().join(format!("{account}.tok"))
}

fn load(account: &str) -> Option<Tokens> {
    use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    let blob = std::fs::read(token_file(account)).ok()?;
    if blob.len() < 32 {
        return None;
    }
    let key = key(false)?;
    let (iv, ct) = blob.split_at(16);
    let iv: [u8; 16] = iv.try_into().ok()?;
    let mut buf = ct.to_vec();
    let plain = cbc::Decryptor::<aes::Aes128>::new(&key.into(), &iv.into()).decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?;
    serde_json::from_slice(plain).ok()
}

fn store(account: &str, t: &Tokens) -> Result<()> {
    use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
    let key = key(true).ok_or_else(|| anyhow!("No se pudo crear la llave de los tokens en el Llavero"))?;
    let iv: [u8; 16] = rand_bytes(16).try_into().unwrap_or([7; 16]);
    let plain = serde_json::to_vec(t)?;
    let mut buf = plain.clone();
    buf.resize(plain.len() + 16, 0);
    let ct = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.into()).encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len()).map_err(|_| anyhow!("cifrado"))?.to_vec();
    let dir = super::tokens_dir();
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{account}.tok.tmp"));
    std::fs::write(&tmp, [iv.as_slice(), &ct].concat())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(tmp, token_file(account))?;
    Ok(())
}

/// Signed in (tokens stored) for this server.
pub fn has_token(account: &str) -> bool {
    token_file(account).exists()
}

/// Sign out: drop the stored tokens.
pub fn forget(account: &str) {
    let _ = std::fs::remove_file(token_file(account));
}

/// Run `f` holding the server's lock file (other proxies may be refreshing too).
fn with_lock<T>(account: &str, f: impl FnOnce() -> T) -> T {
    let dir = super::tokens_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("{account}.lock")));
    #[cfg(unix)]
    if let Ok(f) = &file {
        use std::os::fd::AsRawFd;
        // SAFETY: a valid open descriptor; unlocked when the file closes.
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
    }
    let out = f();
    drop(file);
    out
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).build().into()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn post_form(url: &str, pairs: &[(&str, &str)], basic: Option<(&str, &str)>) -> Result<Value> {
    let body = pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&");
    let mut req = agent().post(url).header("Content-Type", "application/x-www-form-urlencoded").header("Accept", "application/json");
    if let Some((id, secret)) = basic {
        use base64::Engine as _;
        let cred = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", enc(id), enc(secret)));
        req = req.header("Authorization", &format!("Basic {cred}"));
    }
    let mut resp = req.send(body).map_err(|e| anyhow!("{e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| anyhow!("{e}"))?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status >= 400 {
        let msg = v["error_description"].as_str().or(v["error"].as_str()).unwrap_or(&text).to_string();
        bail!("{msg} ({})", v["error"].as_str().unwrap_or(&status.to_string()));
    }
    Ok(v)
}

fn get_json(url: &str) -> Option<Value> {
    let mut r = agent().get(url).header("Accept", "application/json").call().ok()?;
    if r.status().as_u16() != 200 {
        return None;
    }
    serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()
}

/// Token endpoint call with the client's credentials (none, post or basic).
fn token_request<'a>(t: &'a Tokens, mut pairs: Vec<(&'a str, &'a str)>) -> Result<Value> {
    let secret = t.client_secret.as_deref().filter(|s| !s.is_empty());
    let basic = secret.filter(|_| t.auth_method.as_deref() == Some("client_secret_basic")).map(|s| (t.client_id.as_str(), s));
    if basic.is_none() {
        pairs.push(("client_id", &t.client_id));
        if let Some(s) = secret {
            pairs.push(("client_secret", s));
        }
    }
    if let Some(r) = &t.resource {
        pairs.push(("resource", r));
    }
    post_form(&t.token_endpoint, &pairs, basic)
}

fn apply(t: &mut Tokens, tok: &Value) -> Result<()> {
    t.access_token = tok["access_token"].as_str().ok_or_else(|| anyhow!("El servidor no devolvió access_token"))?.to_string();
    if let Some(r) = tok["refresh_token"].as_str() {
        t.refresh_token = Some(r.to_string());
    }
    t.expires_at = tok["expires_in"].as_u64().or_else(|| tok["expires_in"].as_str().and_then(|s| s.parse().ok())).map(|s| now() + s);
    Ok(())
}

/// A fresh access token, refreshing under the lock unless another process already did.
/// `stale` is the token that just failed (or expired).
pub fn refresh(account: &str, stale: Option<&str>) -> Result<String> {
    with_lock(account, || {
        let mut t = load(account).ok_or_else(|| needs_login("Sin sesión"))?;
        if stale.is_some_and(|s| s != t.access_token) && !t.expired() {
            return Ok(t.access_token);
        }
        let Some(rt) = t.refresh_token.clone() else {
            forget(account);
            return Err(needs_login("La sesión venció"));
        };
        match token_request(&t, vec![("grant_type", "refresh_token"), ("refresh_token", &rt)]) {
            Ok(tok) => {
                apply(&mut t, &tok)?;
                store(account, &t)?;
                Ok(t.access_token)
            }
            Err(e) if e.to_string().contains("invalid_grant") || e.to_string().contains("invalid_client") => {
                forget(account);
                Err(needs_login("La sesión venció"))
            }
            Err(e) => Err(e),
        }
    })
}

/// The token to send, refreshed when it expired. `None` when the server was never signed in
/// (it may not need it).
pub fn bearer(account: &str) -> Result<Option<String>> {
    let Some(t) = load(account) else { return Ok(None) };
    if t.expired() {
        return refresh(account, Some(&t.access_token)).map(Some);
    }
    Ok(Some(t.access_token))
}

/// `https://a.b/c/d?x` → (`https://a.b`, `/c/d`).
fn split_url(url: &str) -> (String, String) {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    let start = url.find("://").map(|i| i + 3).unwrap_or(0);
    match url[start..].find('/') {
        Some(i) => (url[..start + i].to_string(), url[start + i..].trim_end_matches('/').to_string()),
        None => (url.to_string(), String::new()),
    }
}

/// `key="value"` from a `WWW-Authenticate` header.
fn auth_param(header: &str, key: &str) -> Option<String> {
    let i = header.find(&format!("{key}="))?;
    let rest = &header[i + key.len() + 1..];
    if let Some(r) = rest.strip_prefix('"') {
        r.split('"').next().map(String::from)
    } else {
        rest.split([',', ' ']).next().map(String::from)
    }
}

struct Discovery {
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    resource: String,
    scope: Option<String>,
    /// The server hands out refresh tokens (Meta, for one, doesn't: its tokens just expire).
    refreshes: bool,
}

fn discover(url: &str, headers: &std::collections::BTreeMap<String, String>) -> Result<Discovery> {
    // An unauthenticated initialize: the 401 says where the metadata is.
    let body = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": super::serve::init_params()}).to_string();
    let mut req = agent().post(url).header("Content-Type", "application/json").header("Accept", "application/json, text/event-stream");
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let resp = req.send(body).map_err(|e| anyhow!("No se pudo contactar {url}: {e}"))?;
    let www = resp.headers().get("www-authenticate").and_then(|h| h.to_str().ok()).unwrap_or("").to_string();
    if resp.status().as_u16() != 401 {
        bail!("El servidor no pidió login (HTTP {}): ya funciona sin conectar", resp.status().as_u16());
    }
    let (origin, path) = split_url(url);
    let mut prm_urls: Vec<String> = auth_param(&www, "resource_metadata").into_iter().collect();
    prm_urls.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
    prm_urls.push(format!("{origin}/.well-known/oauth-protected-resource"));
    let prm = prm_urls.iter().find_map(|u| get_json(u));
    let issuer = prm.as_ref().and_then(|p| p["authorization_servers"][0].as_str()).map(String::from).unwrap_or_else(|| origin.clone());
    let (as_origin, as_path) = split_url(&issuer);
    let as_urls = if as_path.is_empty() {
        vec![format!("{as_origin}/.well-known/oauth-authorization-server"), format!("{as_origin}/.well-known/openid-configuration")]
    } else {
        vec![
            format!("{as_origin}/.well-known/oauth-authorization-server{as_path}"),
            format!("{as_origin}/.well-known/openid-configuration{as_path}"),
            format!("{as_origin}{as_path}/.well-known/openid-configuration"),
        ]
    };
    let meta = as_urls.iter().find_map(|u| get_json(u)).unwrap_or(Value::Null);
    let ep = |k: &str, fallback: &str| meta[k].as_str().map(String::from).unwrap_or_else(|| format!("{as_origin}{fallback}"));
    let registration_endpoint = meta["registration_endpoint"].as_str().map(String::from).or_else(|| meta.is_null().then(|| format!("{as_origin}/register")));
    // Scopes: what the 401 asked for, else what the resource lists; plus offline_access (a
    // refresh token) when the server offers it.
    let mut scopes: Vec<String> = auth_param(&www, "scope")
        .map(|s| s.split_whitespace().map(String::from).collect())
        .or_else(|| prm.as_ref().and_then(|p| p["scopes_supported"].as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default();
    let offers_offline = meta["scopes_supported"].as_array().is_some_and(|a| a.iter().any(|x| x == "offline_access"));
    if offers_offline && !scopes.iter().any(|s| s == "offline_access") {
        scopes.push("offline_access".into());
    }
    Ok(Discovery {
        authorization_endpoint: ep("authorization_endpoint", "/authorize"),
        token_endpoint: ep("token_endpoint", "/token"),
        registration_endpoint,
        resource: prm.as_ref().and_then(|p| p["resource"].as_str()).map(String::from).unwrap_or_else(|| url.split(['?', '#']).next().unwrap_or(url).to_string()),
        scope: (!scopes.is_empty()).then(|| scopes.join(" ")),
        refreshes: meta["grant_types_supported"].as_array().is_none_or(|a| a.iter().any(|g| g == "refresh_token")),
    })
}

static CANCEL: AtomicBool = AtomicBool::new(false);

/// Stop a sign-in waiting for the browser.
pub fn cancel_login() {
    CANCEL.store(true, Ordering::Relaxed);
}

/// Wait for the browser to come back to the loopback listener; returns the code.
fn wait_code(listener: &TcpListener, state: &str) -> Result<String> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        if CANCEL.load(Ordering::Relaxed) {
            bail!("Conexión cancelada");
        }
        if Instant::now() > deadline {
            bail!("Se agotó el tiempo esperando el login (5 min)");
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut line = String::new();
                let _ = BufReader::new(&stream).read_line(&mut line);
                let query = line.split_whitespace().nth(1).and_then(|p| p.split_once('?')).map(|(_, q)| q.to_string()).unwrap_or_default();
                let params: Vec<(String, String)> = query.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), dec(v))).collect();
                let get = |k: &str| params.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
                if get("code").is_none() && get("error").is_none() {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
                let ok = get("state").as_deref() == Some(state) && get("code").is_some();
                let page = if ok {
                    "<h2 style='font-family:-apple-system'>Listo. Ya puedes volver a Fragua.</h2>"
                } else {
                    "<h2 style='font-family:-apple-system'>No se pudo conectar. Vuelve a Fragua e inténtalo de nuevo.</h2>"
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
                if let Some(err) = get("error") {
                    let why = get("error_description").unwrap_or_default();
                    bail!("El servidor rechazó el acceso: {err} {why}");
                }
                if !ok {
                    bail!("Respuesta de login inválida (state)");
                }
                return Ok(get("code").unwrap_or_default());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(150)),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Sign Fragua in to an MCP server: discovery, client registration, browser + PKCE, tokens.
/// Blocking (up to 5 min waiting for the browser): run it off the UI thread.
pub fn login(account: &str, url: &str, headers: &std::collections::BTreeMap<String, String>) -> Result<()> {
    CANCEL.store(false, Ordering::Relaxed);
    let d = discover(url, headers)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let redirect = format!("http://127.0.0.1:{}/callback", listener.local_addr()?.port());
    let reg_url = d.registration_endpoint.clone().ok_or_else(|| anyhow!("Este servidor no permite registro dinámico de clientes: Fragua no puede conectarse por su cuenta"))?;
    let mut reg_body = json!({
        "client_name": "Fragua",
        "redirect_uris": [redirect],
        "grant_types": if d.refreshes { json!(["authorization_code", "refresh_token"]) } else { json!(["authorization_code"]) },
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if let Some(s) = &d.scope {
        reg_body["scope"] = s.clone().into();
    }
    let mut resp = agent().post(&reg_url).header("Content-Type", "application/json").header("Accept", "application/json").send(reg_body.to_string()).map_err(|e| anyhow!("Registro del cliente: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().unwrap_or_default();
    let reg: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status >= 400 || reg["client_id"].as_str().is_none() {
        let msg = reg["error_description"].as_str().or(reg["error"].as_str()).unwrap_or(&text);
        bail!("{msg} — este servidor solo acepta clientes aprobados (no registra a Fragua). Usa «Directo».");
    }
    let mut t = Tokens {
        client_id: reg["client_id"].as_str().unwrap_or_default().to_string(),
        client_secret: reg["client_secret"].as_str().map(String::from),
        auth_method: reg["token_endpoint_auth_method"].as_str().map(String::from),
        token_endpoint: d.token_endpoint.clone(),
        resource: Some(d.resource.clone()),
        access_token: String::new(),
        refresh_token: None,
        expires_at: None,
    };
    let verifier = random_string(64);
    let challenge = {
        use base64::Engine as _;
        use sha2::Digest as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
    };
    let state = random_string(24);
    let sep = if d.authorization_endpoint.contains('?') { '&' } else { '?' };
    let mut auth = format!(
        "{}{sep}response_type=code&client_id={}&redirect_uri={}&code_challenge={challenge}&code_challenge_method=S256&state={state}&resource={}",
        d.authorization_endpoint,
        enc(&t.client_id),
        enc(&redirect),
        enc(&d.resource)
    );
    if let Some(s) = &d.scope {
        auth.push_str(&format!("&scope={}", enc(s)));
    }
    crate::sys::open(&auth);
    let code = wait_code(&listener, &state)?;
    let tok = token_request(&t, vec![("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &redirect), ("code_verifier", &verifier)])?;
    apply(&mut t, &tok)?;
    with_lock(account, || store(account, &t))
}

#[cfg(test)]
mod tests {
    use super::{auth_param, split_url};

    /// Live discovery against Axiom's public metadata (network): `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn discovers_axiom() {
        let d = super::discover("https://mcp.axiom.co/mcp", &Default::default()).unwrap();
        assert!(d.authorization_endpoint.starts_with("https://authorization.axiom.co/"), "{}", d.authorization_endpoint);
        assert!(d.registration_endpoint.is_some());
        assert_eq!(d.resource, "https://mcp.axiom.co/mcp");
        assert_eq!(d.scope.as_deref(), Some("offline_access"));
    }

    #[test]
    fn urls_and_headers() {
        assert_eq!(split_url("https://mcp.axiom.co/mcp"), ("https://mcp.axiom.co".into(), "/mcp".into()));
        assert_eq!(split_url("https://a.b"), ("https://a.b".into(), String::new()));
        assert_eq!(split_url("https://a.b/x/?q=1"), ("https://a.b".into(), "/x".into()));
        let h = r#"Bearer resource_metadata="https://mcp.axiom.co/.well-known/oauth-protected-resource/mcp", scope="read write""#;
        assert_eq!(auth_param(h, "resource_metadata").as_deref(), Some("https://mcp.axiom.co/.well-known/oauth-protected-resource/mcp"));
        assert_eq!(auth_param(h, "scope").as_deref(), Some("read write"));
        assert_eq!(auth_param("Bearer", "scope"), None);
    }
}
