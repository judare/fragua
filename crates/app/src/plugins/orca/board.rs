//! Orca worktrees board (sidebar "Orca worktrees" mode): Orca-managed worktrees and their
//! live terminals, read through Orca's CLI (`orca worktree list/ps --json`). Clicking a row
//! opens a terminal in this app at the worktree's directory.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{ClickEvent, Context, FontWeight, div, prelude::*, px};
use serde_json::Value;

use crate::theme;
use crate::workspace::Workspace;

#[derive(Clone, Debug, Default)]
pub struct OrcaWorktree {
    pub display_name: Option<String>,
    pub repo: String,
    pub branch: String,
    pub path: PathBuf,
    pub linked_issue: Option<String>,
    pub live_terminals: usize,
    pub unread: bool,
    pub preview: Option<String>,
}

impl OrcaWorktree {
    fn label(&self) -> String {
        self.display_name.clone().filter(|s| !s.is_empty()).or_else(|| (!self.branch.is_empty()).then(|| self.branch.clone())).unwrap_or_else(|| self.path.display().to_string())
    }
}

/// The Orca CLI bundled in the app, or `orca` from PATH.
fn orca_cli() -> PathBuf {
    let bundled = PathBuf::from("/Applications/Orca.app/Contents/Resources/bin/orca");
    if bundled.is_file() {
        bundled
    } else {
        PathBuf::from("orca")
    }
}

/// Run `orca <args>` and parse its JSON. Unwraps the `{ ok, result }` envelope when present.
fn run_json(args: &[&str]) -> Result<Value, String> {
    let cli = orca_cli();
    let out = std::process::Command::new(&cli)
        .args(args)
        .output()
        .map_err(|e| format!("no se pudo ejecutar Orca ({}): {e}", cli.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() { format!("Orca devolvió {}", out.status) } else { msg.to_string() });
    }
    let value: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("respuesta de Orca no es JSON: {e}"))?;
    Ok(if value.get("ok").is_some() { value.get("result").cloned().unwrap_or(value) } else { value })
}

fn issue_of(w: &Value, key: &str) -> Option<String> {
    match &w[key] {
        Value::Number(n) => Some(format!("#{n}")),
        Value::String(s) if !s.is_empty() && s != "null" => Some(s.clone()),
        Value::Object(o) => o
            .get("identifier")
            .or_else(|| o.get("key"))
            .or_else(|| o.get("title"))
            .or_else(|| o.get("id"))
            .and_then(|v| v.as_str())
            .map(str::to_string),
        _ => None,
    }
}

fn linked_issue(w: &Value) -> Option<String> {
    issue_of(w, "linkedLinearIssue").or_else(|| issue_of(w, "linkedIssue")).or_else(|| issue_of(w, "linkedPR"))
}

/// `refs/heads/foo` → `foo` (Orca reports branch refs).
fn short_branch(s: &str) -> String {
    s.strip_prefix("refs/heads/").unwrap_or(s).to_string()
}

/// Last meaningful line of a terminal preview (TUI borders and blank lines dropped).
fn preview_line(w: &Value) -> Option<String> {
    let preview = w["preview"].as_str()?;
    let line = preview.lines().map(str::trim).filter(|l| !l.is_empty()).filter(|l| !l.chars().all(|c| "─-═_| ".contains(c))).last()?;
    let one: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    (!one.is_empty()).then_some(one)
}

fn row_from_list(w: &Value, ps: &HashMap<String, Value>) -> OrcaWorktree {
    let path = w["path"].as_str().unwrap_or_default();
    let live = ps.get(path);
    OrcaWorktree {
        display_name: w["displayName"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
        repo: live.and_then(|p| p["repo"].as_str()).unwrap_or_default().to_string(),
        branch: short_branch(w["branch"].as_str().unwrap_or_default()),
        path: PathBuf::from(path),
        linked_issue: linked_issue(w),
        live_terminals: live.and_then(|p| p["liveTerminalCount"].as_u64()).unwrap_or(0) as usize,
        unread: live.and_then(|p| p["unread"].as_bool()).unwrap_or(false),
        preview: live.and_then(preview_line),
    }
}

fn row_from_ps(w: &Value) -> OrcaWorktree {
    let path = w["path"].as_str().unwrap_or_default();
    OrcaWorktree {
        display_name: None,
        repo: w["repo"].as_str().unwrap_or_default().to_string(),
        branch: short_branch(w["branch"].as_str().unwrap_or_default()),
        path: PathBuf::from(path),
        linked_issue: linked_issue(w),
        live_terminals: w["liveTerminalCount"].as_u64().unwrap_or(0) as usize,
        unread: w["unread"].as_bool().unwrap_or(false),
        preview: preview_line(w),
    }
}

/// Read Orca's worktrees. Blocks (spawns the CLI); call off the main thread.
pub fn fetch() -> Result<Vec<OrcaWorktree>, String> {
    let list = run_json(&["worktree", "list", "--json"]);
    let ps = run_json(&["worktree", "ps", "--json"]);

    let ps_arr = ps.as_ref().ok().and_then(|v| v["worktrees"].as_array());
    let list_arr = list.as_ref().ok().and_then(|v| v["worktrees"].as_array());

    let mut ps_map: HashMap<String, Value> = HashMap::new();
    if let Some(arr) = ps_arr {
        for w in arr {
            if let Some(p) = w["path"].as_str() {
                ps_map.insert(p.to_string(), w.clone());
            }
        }
    }

    let mut rows: Vec<OrcaWorktree> = Vec::new();
    if let Some(arr) = list_arr {
        rows.extend(arr.iter().map(|w| row_from_list(w, &ps_map)));
    }
    if rows.is_empty() {
        if let Some(arr) = ps_arr {
            rows.extend(arr.iter().map(row_from_ps));
        }
    }
    if rows.is_empty() {
        if let (Err(e), Err(_)) = (&list, &ps) {
            return Err(e.clone());
        }
    }

    rows.sort_by(|a, b| b.unread.cmp(&a.unread).then_with(|| b.live_terminals.cmp(&a.live_terminals)).then_with(|| a.label().to_lowercase().cmp(&b.label().to_lowercase())));
    Ok(rows)
}

impl Workspace {
    /// Refresh the board every few seconds while it is on screen (the CLI is a subprocess).
    pub(crate) fn ensure_orca_tick(&mut self, cx: &mut Context<Self>) {
        if self.orca_tick.is_some() {
            return;
        }
        self.orca_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                let result = cx.background_executor().spawn(async { fetch() }).await;
                let keep = this
                    .update(cx, |this, cx| {
                        match result {
                            Ok(rows) => {
                                this.orca_rows = rows;
                                this.orca_error = None;
                            }
                            Err(e) => this.orca_error = Some(e.into()),
                        }
                        let on = this.orca_board_visible();
                        if on {
                            cx.notify();
                        } else {
                            this.orca_tick = None;
                        }
                        on
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                gpui::Timer::after(Duration::from_secs(3)).await;
            }
        }));
    }

    pub(crate) fn render_orca_board(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.ensure_orca_tick(cx);
        let rows = self.orca_rows.clone();
        let unread = rows.iter().filter(|w| w.unread).count();
        let mut summary = vec![format!("{} worktree{}", rows.len(), if rows.len() == 1 { "" } else { "s" })];
        if unread > 0 {
            summary.push(format!("{unread} unread"));
        }
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(6.))
            .pb(px(8.))
            .child(div().flex_1().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT_FAINT)).child("ORCA WORKTREES"))
            .child(div().text_size(px(11.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(summary.join(" · ")));
        let mut list = div().id("orca-board").flex().flex_col().gap(px(8.)).px(px(10.)).pb(px(16.)).flex_1().min_h_0().overflow_y_scroll();
        if let Some(err) = self.orca_error.clone() {
            list = list.child(
                div()
                    .px(px(6.))
                    .py(px(10.))
                    .text_size(px(12.5))
                    .text_color(theme::rgb(0xe06c75))
                    .child(format!("No se pudo consultar Orca: {err}")),
            );
            list = list.child(
                div()
                    .px(px(6.))
                    .text_size(px(12.))
                    .text_color(theme::rgb(theme::TEXT_FAINT))
                    .child("Abre Orca con ⌘⌥O (o el botón Orca) y vuelve a este panel; se actualiza solo."),
            );
        } else if rows.is_empty() {
            list = list.child(
                div()
                    .px(px(6.))
                    .py(px(10.))
                    .text_size(px(12.5))
                    .text_color(theme::rgb(theme::TEXT_FAINT))
                    .child("No hay worktrees de Orca. Abre Orca con ⌘⌥O y crea o abre un worktree; aquí verás su estado y podrás abrir una terminal local en él."),
            );
        }
        for (i, w) in rows.into_iter().enumerate() {
            list = list.child(self.render_orca_card(i, w, cx));
        }
        div().flex().flex_col().size_full().child(header).child(list).into_any_element()
    }

    fn render_orca_card(&self, i: usize, w: OrcaWorktree, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (dot, right) = if w.unread {
            (0xe5c07b, "unread".to_string())
        } else if w.live_terminals > 0 {
            (0x98c379, format!("{} term{}", w.live_terminals, if w.live_terminals == 1 { "" } else { "s" }))
        } else {
            (0x5c6370, String::new())
        };
        let border = if w.unread { 0x7a6232 } else { theme::BORDER };
        let mut meta: Vec<String> = Vec::new();
        if !w.repo.is_empty() {
            meta.push(w.repo.clone());
        }
        if !w.branch.is_empty() {
            meta.push(w.branch.clone());
        }
        if let Some(issue) = &w.linked_issue {
            meta.push(issue.clone());
        }
        let path = w.path.display().to_string().replace(&std::env::var("HOME").unwrap_or_default(), "~");
        let preview = w.preview.clone();
        let dir = w.path.clone();
        div()
            .id(("orca-wt", i))
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme::rgb(theme::EDITOR_BG))
            .border_1()
            .border_color(theme::rgb(border))
            .cursor_pointer()
            .hover(|s| s.bg(theme::rgb(theme::HOVER)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_terminal(Some(dir.clone()), None, window, cx);
                this.persist(cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(div().size(px(8.)).flex_none().rounded_full().bg(theme::rgb(dot)))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT)).child(w.label()))
                    .child(div().flex_none().text_size(px(11.)).font_family(theme::MONO_FONT).text_color(theme::rgb(if w.unread { 0xe5c07b } else { theme::TEXT_MUTED })).child(right)),
            )
            .when(!meta.is_empty(), |d| {
                d.child(div().flex().gap(px(6.)).text_size(px(11.)).text_color(theme::rgb(theme::TEXT_MUTED)).child(meta.join(" · ")))
            })
            .when_some(preview, |d, p| {
                let one: String = p.split_whitespace().collect::<Vec<_>>().join(" ");
                let one = if one.chars().count() > 160 { format!("{}…", one.chars().take(160).collect::<String>()) } else { one };
                d.child(div().text_size(px(12.)).line_height(px(16.)).text_color(theme::rgb(theme::TEXT_MUTED)).line_clamp(2).child(one))
            })
            .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(11.)).font_family(theme::MONO_FONT).text_color(theme::rgb(theme::TEXT_FAINT)).child(path))
            .into_any_element()
    }
}
