//! The proxy's side toward the real MCP server: Streamable HTTP (JSON or SSE answers, session
//! id, the project's bearer token refreshed on 401) or a stdio child (newline-delimited JSON,
//! answers matched to requests by id).

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio as Pipe};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::oauth;

/// Whether an error means "sign in again in Fragua".
pub fn is_auth(e: &anyhow::Error) -> bool {
    e.downcast_ref::<oauth::AuthError>().is_some()
}

/// The server dropped our MCP session (HTTP 404 with a session id): initialize again.
#[derive(Debug)]
struct SessionGone;

impl std::fmt::Display for SessionGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MCP session expired")
    }
}

impl std::error::Error for SessionGone {}

const MAX_BODY: u64 = 64 * 1024 * 1024;

pub struct Http {
    account: String,
    url: String,
    headers: BTreeMap<String, String>,
    session: Mutex<Option<String>>,
    proto: Mutex<Option<String>>,
    init: Mutex<Option<Value>>,
    agent: ureq::Agent,
}

impl Http {
    pub fn new(account: &str, url: &str, headers: &BTreeMap<String, String>) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(15 * 60)))
            .http_status_as_error(false)
            .build()
            .into();
        Self { account: account.into(), url: url.into(), headers: headers.clone(), session: Mutex::new(None), proto: Mutex::new(None), init: Mutex::new(None), agent }
    }

    /// `initialize` + `notifications/initialized`. Returns the server's result.
    pub fn initialize(&self, params: &Value) -> Result<Value> {
        *self.session.lock().unwrap() = None;
        let msg = json!({"jsonrpc": "2.0", "id": "fragua-init", "method": "initialize", "params": params});
        let resp = self.post(&msg, true)?.ok_or_else(|| anyhow!("initialize sin respuesta"))?;
        if let Some(e) = resp.get("error") {
            bail!("initialize: {}", e["message"].as_str().unwrap_or("error"));
        }
        let result = resp.get("result").cloned().unwrap_or(Value::Null);
        *self.proto.lock().unwrap() = result["protocolVersion"].as_str().map(String::from);
        *self.init.lock().unwrap() = Some(params.clone());
        let _ = self.post(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), true);
        Ok(result)
    }

    /// Send a request, return the server's JSON-RPC response. Re-initializes once if the
    /// server forgot the session.
    pub fn request(&self, msg: &Value) -> Result<Value> {
        match self.post(msg, true) {
            Err(e) if e.downcast_ref::<SessionGone>().is_some() => {
                let params = self.init.lock().unwrap().clone().unwrap_or_else(super::serve::init_params);
                self.initialize(&params)?;
                self.post(msg, true)?.ok_or_else(|| anyhow!("sin respuesta"))
            }
            r => r?.ok_or_else(|| anyhow!("sin respuesta")),
        }
    }

    pub fn notify(&self, msg: &Value) {
        let _ = self.post(msg, true);
    }

    fn post(&self, msg: &Value, retry_auth: bool) -> Result<Option<Value>> {
        let token = oauth::bearer(&self.account)?;
        let mut req = self.agent.post(&self.url).header("Content-Type", "application/json").header("Accept", "application/json, text/event-stream");
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        if let Some(t) = &token {
            req = req.header("Authorization", &format!("Bearer {t}"));
        }
        let session = self.session.lock().unwrap().clone();
        if let Some(s) = &session {
            req = req.header("Mcp-Session-Id", s);
        }
        if let Some(p) = self.proto.lock().unwrap().clone() {
            req = req.header("MCP-Protocol-Version", &p);
        }
        let mut resp = req.send(msg.to_string()).map_err(|e| anyhow!("{}: {e}", self.url))?;
        let status = resp.status().as_u16();
        if status == 401 {
            if retry_auth && let Some(t) = &token {
                oauth::refresh(&self.account, Some(t))?;
                return self.post(msg, false);
            }
            return Err(oauth::needs_login(if token.is_some() { "La sesión venció" } else { "Sin sesión" }));
        }
        if status == 404 && session.is_some() {
            return Err(SessionGone.into());
        }
        if status == 202 || status == 204 {
            return Ok(None);
        }
        if status >= 400 {
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            bail!("HTTP {status}: {}", text.chars().take(400).collect::<String>());
        }
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|h| h.to_str().ok()) {
            *self.session.lock().unwrap() = Some(s.to_string());
        }
        let id = msg.get("id").cloned();
        let sse = resp.headers().get("content-type").and_then(|h| h.to_str().ok()).is_some_and(|c| c.contains("text/event-stream"));
        if sse {
            let reader = BufReader::new(resp.body_mut().as_reader());
            return Ok(Some(read_sse(reader, id.as_ref())?));
        }
        let text = resp.body_mut().with_config().limit(MAX_BODY).read_to_string().map_err(|e| anyhow!("{e}"))?;
        if text.trim().is_empty() {
            return Ok(None);
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| anyhow!("respuesta inválida: {e}"))?;
        Ok(Some(pick(v, id.as_ref()).ok_or_else(|| anyhow!("la respuesta no trae el id pedido"))?))
    }
}

/// The response to `id` in a message or batch.
fn pick(v: Value, id: Option<&Value>) -> Option<Value> {
    match v {
        Value::Array(items) => items.into_iter().find_map(|m| pick(m, id)),
        m if m.get("method").is_none() && (id.is_none() || m.get("id") == id) => Some(m),
        _ => None,
    }
}

/// Read SSE events until the response to `id` shows up.
fn read_sse(reader: impl BufRead, id: Option<&Value>) -> Result<Value> {
    let mut data = String::new();
    for line in reader.lines() {
        let line = line?;
        if let Some(d) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.strip_prefix(' ').unwrap_or(d));
        } else if line.is_empty() && !data.is_empty() {
            let event = std::mem::take(&mut data);
            if let Ok(v) = serde_json::from_str::<Value>(&event)
                && let Some(m) = pick(v, id)
            {
                return Ok(m);
            }
        }
    }
    if let Ok(v) = serde_json::from_str::<Value>(&data)
        && let Some(m) = pick(v, id)
    {
        return Ok(m);
    }
    bail!("el servidor cerró el stream sin responder")
}

type Pending = Arc<Mutex<HashMap<String, mpsc::Sender<Value>>>>;

pub struct Stdio {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Pending,
}

impl Stdio {
    /// Start the server. Its notifications go to `on_notify`; requests it makes to the client
    /// (sampling, roots…) get "method not found".
    pub fn spawn(command: &str, args: &[String], env: &BTreeMap<String, String>, cwd: Option<&str>, on_notify: Box<dyn Fn(Value) + Send>) -> Result<Self> {
        let mut cmd = crate::sys::command(command);
        cmd.args(args).envs(env).stdin(Pipe::piped()).stdout(Pipe::piped()).stderr(Pipe::inherit());
        if let Some(d) = cwd.filter(|d| std::path::Path::new(d).is_dir()) {
            cmd.current_dir(d);
        }
        let mut child = cmd.spawn().map_err(|e| anyhow!("No se pudo iniciar `{command}`: {e}"))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or_else(|| anyhow!("sin stdin"))?));
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("sin stdout"))?;
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (p, w) = (pending.clone(), stdin.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match (v.get("id"), v.get("method")) {
                    (Some(id), None) => {
                        if let Some(tx) = p.lock().unwrap().remove(&id.to_string()) {
                            let _ = tx.send(v);
                        }
                    }
                    (Some(id), Some(_)) => {
                        let reply = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Not supported through Fragua"}});
                        let mut w = w.lock().unwrap();
                        let _ = writeln!(w, "{reply}");
                        let _ = w.flush();
                    }
                    (None, Some(_)) => on_notify(v),
                    _ => {}
                }
            }
            // Server gone: fail whoever is waiting.
            p.lock().unwrap().clear();
        });
        Ok(Self { child: Mutex::new(child), stdin, pending })
    }

    fn write(&self, msg: &Value) -> Result<()> {
        let mut w = self.stdin.lock().unwrap();
        writeln!(w, "{msg}")?;
        w.flush()?;
        Ok(())
    }

    pub fn request(&self, msg: &Value) -> Result<Value> {
        let id = msg.get("id").ok_or_else(|| anyhow!("request sin id"))?.to_string();
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        if let Err(e) = self.write(msg) {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        rx.recv_timeout(Duration::from_secs(15 * 60)).map_err(|_| {
            self.pending.lock().unwrap().remove(&id);
            anyhow!("el servidor MCP no respondió (o se cerró)")
        })
    }

    pub fn notify(&self, msg: &Value) {
        let _ = self.write(msg);
    }

    pub fn kill(&self) {
        let mut c = self.child.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    }
}

pub enum Upstream {
    Http(Box<Http>),
    Stdio(Stdio),
}

impl Upstream {
    pub fn initialize(&self, params: &Value) -> Result<Value> {
        match self {
            Upstream::Http(h) => h.initialize(params),
            Upstream::Stdio(s) => {
                let resp = s.request(&json!({"jsonrpc": "2.0", "id": "fragua-init", "method": "initialize", "params": params}))?;
                if let Some(e) = resp.get("error") {
                    bail!("initialize: {}", e["message"].as_str().unwrap_or("error"));
                }
                s.notify(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
                Ok(resp.get("result").cloned().unwrap_or(Value::Null))
            }
        }
    }

    pub fn request(&self, msg: &Value) -> Result<Value> {
        match self {
            Upstream::Http(h) => h.request(msg),
            Upstream::Stdio(s) => s.request(msg),
        }
    }

    pub fn notify(&self, msg: &Value) {
        match self {
            Upstream::Http(h) => h.notify(msg),
            Upstream::Stdio(s) => s.notify(msg),
        }
    }

    pub fn shutdown(&self) {
        if let Upstream::Stdio(s) = self {
            s.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{pick, read_sse};
    use serde_json::json;

    #[test]
    fn sse_and_batches() {
        let stream = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\n data: \"result\":{}}\n\n";
        let stream = stream.replace("\n data", "\ndata");
        let v = read_sse(std::io::Cursor::new(stream), Some(&json!(7))).unwrap();
        assert_eq!(v["id"], 7);
        let batch = json!([{"jsonrpc": "2.0", "id": 1, "result": 1}, {"jsonrpc": "2.0", "id": 2, "result": 2}]);
        assert_eq!(pick(batch, Some(&json!(2))).unwrap()["result"], 2);
    }
}
