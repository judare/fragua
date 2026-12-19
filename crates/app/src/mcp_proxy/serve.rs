//! `juan-terminal --mcp-proxy <alias> <project-id>`: the stdio MCP server Claude starts as
//! `fragua_<alias>`. It connects to the real server with that project's account and relays
//! every request (tools, resources, prompts, pagination) unchanged; requests run in parallel.

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::upstream::{Http, Stdio, Upstream, is_auth};
use super::{Target, account, route_by_alias};

/// What Fragua says about itself when it initializes against a server on its own (probe, login).
pub fn init_params() -> Value {
    json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "Fragua", "version": env!("CARGO_PKG_VERSION")}})
}

type Out = Arc<Mutex<std::io::Stdout>>;

fn send(out: &Out, v: &Value) {
    let mut o = out.lock().unwrap();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

fn error_reply(id: &Value, method: &str, msg: &str) -> Value {
    if method == "tools/call" {
        // A tool error Claude reads (and can relay), not a protocol failure.
        json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": msg}], "isError": true}})
    } else {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": msg}})
    }
}

pub fn run(alias: &str, project_id: &str) {
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    let route = route_by_alias(alias);
    let name = route.as_ref().map(|r| r.name.strip_prefix("claude.ai ").unwrap_or(&r.name).to_string()).unwrap_or_else(|| alias.to_string());
    let upstream: Result<Upstream, String> = match route.as_ref().map(|r| &r.target) {
        None => Err(format!("{alias} ya no pasa por Fragua")),
        Some(Target::Http { url, headers }) => Ok(Upstream::Http(Box::new(Http::new(&account(project_id, alias), url, headers)))),
        Some(Target::Stdio { command, args, env, cwd }) => {
            let o = out.clone();
            Stdio::spawn(command, args, env, cwd.as_deref(), Box::new(move |n| send(&o, &n))).map(Upstream::Stdio).map_err(|e| e.to_string())
        }
    };
    // Set once initialize ran: why the server isn't usable, if it isn't.
    let mut broken: Option<String> = upstream.as_ref().err().cloned();
    let upstream = upstream.ok().map(Arc::new);

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let Some(id) = msg.get("id").cloned() else {
            // Notifications: ours to send for initialized; the rest (cancelled…) pass through.
            if method != "notifications/initialized"
                && broken.is_none()
                && let Some(u) = &upstream
            {
                let (u, msg) = (u.clone(), msg.clone());
                std::thread::spawn(move || u.notify(&msg));
            }
            continue;
        };
        if method.is_empty() {
            continue; // A reply to something we never asked.
        }
        if method == "initialize" {
            let params = msg.get("params").cloned().unwrap_or_else(init_params);
            let requested = params["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
            let result = match upstream.as_ref().map(|u| u.initialize(&params)) {
                Some(Ok(r)) => r,
                other => {
                    let why = match other {
                        Some(Err(e)) if is_auth(&e) => format!("{name} needs a sign-in for this project: ask the user to connect it in Fragua → MCP servers ({e})."),
                        Some(Err(e)) => format!("{name} is unreachable through Fragua: {e}"),
                        _ => broken.clone().unwrap_or_default(),
                    };
                    broken = Some(why.clone());
                    json!({"protocolVersion": requested, "capabilities": {"tools": {}}, "serverInfo": {"name": format!("fragua_{alias}"), "version": env!("CARGO_PKG_VERSION")}, "instructions": why})
                }
            };
            send(&out, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
            continue;
        }
        if let Some(why) = &broken {
            let reply = match method.as_str() {
                "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                "tools/list" => json!({"jsonrpc": "2.0", "id": id, "result": {"tools": []}}),
                _ => error_reply(&id, &method, why),
            };
            send(&out, &reply);
            continue;
        }
        let Some(u) = upstream.clone() else { continue };
        let out = out.clone();
        std::thread::spawn(move || {
            let reply = match u.request(&msg) {
                Ok(mut r) => {
                    r["id"] = id;
                    r
                }
                Err(e) => error_reply(&id, &method, &e.to_string()),
            };
            send(&out, &reply);
        });
    }
    if let Some(u) = upstream {
        u.shutdown();
    }
}
