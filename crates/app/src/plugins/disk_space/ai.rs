//! Asking Claude from the Disk space page: `claude -p` with a metadata-only prompt
//! (`disk_space::advice`), one turn, with no tools (`--tools ""`), no MCP servers and no user,
//! project or local settings (so no hooks run), from an empty folder of its own.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::AtomicBool;

use disk_space::advice::{self, Advice};

fn os_name() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    }
}

/// `prompt` → Claude's answer as text. Blocking (~5–20 s): run it off the main thread.
fn run(prompt: &str) -> Result<String, String> {
    let claude = crate::moli::claude_bin().ok_or("No encontré `claude` instalado.")?;
    // An empty working folder: nothing to read there even if a tool slipped through.
    let cwd = std::env::temp_dir().join(format!("fragua-disk-ask-{}", std::process::id()));
    std::fs::create_dir_all(&cwd).map_err(|e| format!("No se pudo preparar la consulta: {e}"))?;
    let mut child = crate::sys::command(claude)
        .args(["-p", "--output-format", "text", "--max-turns", "1", "--strict-mcp-config", "--tools", "", "--setting-sources", "", "--no-session-persistence"])
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("No se pudo ejecutar claude: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(prompt.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("claude falló: {}", if err.trim().is_empty() { text.as_str() } else { err.trim() }));
    }
    Ok(text)
}

/// "Preguntar a Claude" about one folder.
pub fn ask(path: &Path, cancel: &AtomicBool) -> Result<Advice, String> {
    let summary = advice::summarize(path, cancel);
    let home = disk_space::rules::Places::current().home;
    let text = run(&advice::prompt(&summary, os_name(), &home, std::time::SystemTime::now()))?;
    advice::parse(&text).ok_or_else(|| "Claude no respondió en el formato esperado.".into())
}
