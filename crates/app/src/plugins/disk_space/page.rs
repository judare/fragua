//! "Espacio en disco" tab. Its Disco tab lives here: free space per drive, folders that can go
//! (build output, package caches), folders to review, and an explorer of the biggest entries in
//! any folder, each row able to ask Claude what it is. The other tabs are `machine.rs`.
//!
//! Scans and deletions run on plain threads and report through one channel, read by a single
//! task on the page: nothing polls, and closing the tab sets `cancel`, which every walk checks.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use disk_space::advice::{Advice, Verdict};
use disk_space::rules::Places;
use disk_space::{Action, Entry, Finding, Kind, Safety, human_size, remove, scan};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{ClickEvent, Context, FocusHandle, Focusable, FontWeight, Render, Window, div, prelude::*, px};

use crate::plugins::detail::{button, primary_button};
use crate::theme;

/// Rows under this size are counted but not listed (hundreds of tiny `__pycache__`).
const MIN_LISTED: u64 = 1024 * 1024;
/// How deep the search goes from each drive root (`D:/work/client/app/desktop/src-tauri/target`
/// is 6 levels down). System folders are skipped and a recognised folder is not walked into.
const DRIVE_DEPTH: usize = 10;
/// An armed delete button goes back to normal after this long without the second click.
const ARMED_FOR: Duration = Duration::from_secs(5);

enum Msg {
    Found(Finding),
    ScanDone,
    /// Children of the explored folder, each with what the rules say it is.
    Children(PathBuf, Vec<(Entry, Option<Kind>)>, bool),
    Deleted(Deleted),
    Advice(PathBuf, Result<Advice, String>),
}

/// What a delete, trash or empty-bin left behind.
struct Deleted {
    path: PathBuf,
    action: Action,
    /// Bytes that are no longer on disk (0 when moved to the Trash).
    freed: u64,
    /// Bytes still at `path` (files in use, or a removal that stopped halfway).
    remaining: u64,
    res: Result<u64, String>,
}

#[derive(Clone)]
struct Item {
    entry: Entry,
    kind: Option<Kind>,
    /// First click on "Borrar" arms it (until [`ARMED_FOR`] passes); the second one deletes.
    armed: Option<Instant>,
    deleting: bool,
    asking: bool,
    advice: Option<Result<Advice, String>>,
}

impl Item {
    fn new(entry: Entry, kind: Option<Kind>) -> Self {
        Item { entry, kind, armed: None, deleting: false, asking: false, advice: None }
    }

    /// What its button does; a folder no rule knows goes to the Trash.
    fn action(&self) -> Action {
        self.kind.map_or(Action::Trash, Kind::action)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum List {
    Clean,
    Review,
    Explore,
}

pub struct DiskSpacePage {
    pub focus: FocusHandle,
    places: Arc<Places>,
    tx: UnboundedSender<Msg>,
    cancel: Arc<AtomicBool>,
    /// Stops the measurement of the folder shown in Explorar when another one is picked.
    explore_cancel: Arc<AtomicBool>,
    volumes: Vec<(PathBuf, u64, u64)>,
    clean: Vec<Item>,
    review: Vec<Item>,
    /// Recognised folders too small to list: (count, bytes).
    small: (usize, u64),
    scanning: bool,
    scanned: bool,
    /// Folder shown in Explorar; `None` until a drive (or the home folder) is picked, so opening
    /// the tab reads nothing from disk.
    explore_path: Option<PathBuf>,
    explore: Vec<Item>,
    exploring: bool,
    freed: u64,
    message: Option<String>,
}

impl Drop for DiskSpacePage {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.explore_cancel.store(true, Ordering::Relaxed);
    }
}

impl DiskSpacePage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = unbounded::<Msg>();
        cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.next().await {
                if this.update(cx, |p, cx| p.handle(msg, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Every drive, for its Recycle Bin and Windows upgrade leftovers.
        let places = Arc::new(Places { drives: crate::sys::volumes(), ..Places::current() });
        let mut page = DiskSpacePage {
            focus: cx.focus_handle(),
            places,
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
            explore_cancel: Arc::new(AtomicBool::new(false)),
            volumes: Vec::new(),
            clean: Vec::new(),
            review: Vec::new(),
            small: (0, 0),
            scanning: false,
            scanned: false,
            explore_path: None,
            explore: Vec::new(),
            exploring: false,
            freed: 0,
            message: None,
        };
        page.refresh_volumes();
        page
    }

    fn refresh_volumes(&mut self) {
        self.volumes = crate::sys::volumes().into_iter().filter_map(|v| crate::sys::volume_space(&v).map(|(f, t)| (v, f, t))).collect();
    }

    fn handle(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::Found(f) => {
                if f.entry.bytes < MIN_LISTED {
                    self.small.0 += 1;
                    self.small.1 += f.entry.bytes;
                } else {
                    let list = if f.safety() == Safety::Regenerable { &mut self.clean } else { &mut self.review };
                    if !list.iter().any(|i| i.entry.path == f.entry.path) {
                        list.push(Item::new(f.entry, Some(f.kind)));
                        list.sort_by_key(|i| std::cmp::Reverse(i.entry.bytes));
                    }
                }
            }
            Msg::ScanDone => {
                self.scanning = false;
                self.scanned = true;
            }
            Msg::Children(path, entries, done) => {
                if self.explore_path.as_ref() == Some(&path) {
                    let old = std::mem::take(&mut self.explore);
                    self.explore = entries
                        .into_iter()
                        .map(|(e, kind)| {
                            // Keep Claude's answers across progress updates.
                            let prev = old.iter().find(|i| i.entry.path == e.path);
                            Item { advice: prev.and_then(|p| p.advice.clone()), asking: prev.is_some_and(|p| p.asking), ..Item::new(e, kind) }
                        })
                        .collect();
                    self.exploring = !done;
                }
            }
            Msg::Deleted(Deleted { path, action, freed, remaining, res }) => {
                self.freed += freed;
                // What is left stays listed with its new size; a folder that is gone leaves.
                if remaining > 0 {
                    if let Some(i) = self.item_mut(&path) {
                        i.deleting = false;
                        i.armed = None;
                        i.entry.bytes = remaining;
                    }
                } else {
                    for list in [&mut self.clean, &mut self.review, &mut self.explore] {
                        list.retain(|i| i.entry.path != path);
                    }
                }
                self.message = Some(match res {
                    Ok(_) if action == Action::Trash => format!("Movido a la Papelera: {}", path.display()),
                    Ok(left) if left > 0 || remaining > 0 => format!("Liberado {} · quedan {} en uso ({left} elementos)", human_size(freed), human_size(remaining)),
                    Ok(_) => format!("Liberado {}", human_size(freed)),
                    Err(e) if freed > 0 => format!("Se liberó {} pero no se pudo borrar todo {}: {e}", human_size(freed), path.display()),
                    Err(e) => format!("No se pudo borrar {}: {e}", path.display()),
                });
                self.refresh_volumes();
            }
            Msg::Advice(path, res) => {
                for list in [&mut self.clean, &mut self.review, &mut self.explore] {
                    if let Some(i) = list.iter_mut().find(|i| i.entry.path == path) {
                        i.asking = false;
                        i.advice = Some(res.clone());
                    }
                }
            }
        }
        cx.notify();
    }

    fn item_mut(&mut self, path: &Path) -> Option<&mut Item> {
        self.clean.iter_mut().chain(self.review.iter_mut()).chain(self.explore.iter_mut()).find(|i| i.entry.path == path)
    }

    fn list(&self, which: List) -> &[Item] {
        match which {
            List::Clean => &self.clean,
            List::Review => &self.review,
            List::Explore => &self.explore,
        }
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.clean.clear();
        self.review.clear();
        self.small = (0, 0);
        self.message = None;
        let drives: Vec<PathBuf> = self.volumes.iter().map(|(p, _, _)| p.clone()).collect();
        let (tx, cancel, places) = (self.tx.clone(), self.cancel.clone(), self.places.clone());
        std::thread::spawn(move || {
            // Caches first: they sit in skipped folders (AppData, Library) and are the quick wins.
            scan::find_known(&places, &cancel, |f| {
                let _ = tx.unbounded_send(Msg::Found(f));
            });
            scan::find_in_projects(&drives, DRIVE_DEPTH, &cancel, |f| {
                let _ = tx.unbounded_send(Msg::Found(f));
            });
            let _ = tx.unbounded_send(Msg::ScanDone);
        });
        cx.notify();
    }

    fn explore_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        // The previous folder's walk stops (closing the page stops this one, see `Drop`).
        self.explore_cancel.store(true, Ordering::Relaxed);
        self.explore_cancel = Arc::new(AtomicBool::new(false));
        self.explore_path = Some(path.clone());
        self.explore.clear();
        self.exploring = true;
        let (tx, cancel) = (self.tx.clone(), self.explore_cancel.clone());
        std::thread::spawn(move || {
            // Rules read the disk (and may run git): classified here, once per child.
            let mut kinds: std::collections::HashMap<PathBuf, Option<Kind>> = std::collections::HashMap::new();
            let mut classify = |entries: &[Entry]| -> Vec<(Entry, Option<Kind>)> {
                entries
                    .iter()
                    .map(|e| {
                        let kind = *kinds.entry(e.path.clone()).or_insert_with(|| if e.is_dir { disk_space::rules::classify_dir(&e.path) } else { None });
                        (e.clone(), kind)
                    })
                    .collect()
            };
            let mut last = Instant::now();
            let all = scan::children(&path, &cancel, |so_far| {
                // Progress at most every 300 ms: a list repaint per child would flood the UI.
                if last.elapsed().as_millis() >= 300 {
                    last = Instant::now();
                    let _ = tx.unbounded_send(Msg::Children(path.clone(), classify(so_far), false));
                }
            });
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let all = classify(&all);
            let _ = tx.unbounded_send(Msg::Children(path, all, true));
        });
        cx.notify();
    }

    fn delete(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let places = self.places.clone();
        let Some(item) = self.item_mut(&path) else { return };
        if item.deleting {
            return;
        }
        if item.armed.is_none_or(|t| t.elapsed() >= ARMED_FOR) {
            item.armed = Some(Instant::now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ARMED_FOR).await;
                let _ = this.update(cx, |page, cx| {
                    if let Some(i) = page.item_mut(&path)
                        && !i.deleting
                        && i.armed.is_some_and(|t| t.elapsed() >= ARMED_FOR)
                    {
                        i.armed = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        if let Some(why) = remove::refuse(&path, &places) {
            item.armed = None;
            self.message = Some(why.to_string());
            cx.notify();
            return;
        }
        item.deleting = true;
        let (bytes, action, tx, cancel) = (item.entry.bytes, item.action(), self.tx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let res = match action {
                Action::Delete => remove::delete(&path, &places),
                Action::Trash => crate::sys::trash(&path).map(|_| 0).map_err(|e| e.to_string()),
                Action::EmptyRecycleBin => crate::sys::empty_trash(path.parent()).map(|_| 0).map_err(|e| e.to_string()),
                Action::Manual(_) => Err("Esto se hace fuera de Fragua.".into()),
            };
            // Measured again: a removal can stop halfway, and files in use stay behind.
            let remaining = scan::measure(&path, &cancel).bytes;
            let freed = if action == Action::Trash { 0 } else { bytes.saturating_sub(remaining) };
            let _ = tx.unbounded_send(Msg::Deleted(Deleted { path, action, freed, remaining, res }));
        });
        cx.notify();
    }

    fn ask(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(item) = self.item_mut(&path) else { return };
        if item.asking {
            return;
        }
        item.asking = true;
        item.advice = None;
        let (tx, cancel) = (self.tx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let res = super::ai::ask(&path, &cancel);
            let _ = tx.unbounded_send(Msg::Advice(path, res));
        });
        cx.notify();
    }

    /// One card per drive; clicking it explores the drive.
    fn volumes_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut row = div().flex().flex_wrap().gap(px(10.));
        for (ix, (path, free, total)) in self.volumes.iter().enumerate() {
            let selected = self.explore_path.as_ref().is_some_and(|p| p.starts_with(path));
            let root = path.clone();
            let used = 1.0 - *free as f32 / (*total).max(1) as f32;
            let low = (*free as f64) < 0.1 * *total as f64;
            row = row.child(
                div()
                    .id(("drive", ix))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .w(px(220.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(theme::rgb(if selected { theme::INFO } else { theme::BORDER }))
                    .hover(|s| s.bg(theme::rgb(theme::HOVER)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.explore_to(root.clone(), cx)))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(12.5))
                            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT)).child(path.display().to_string()))
                            .child(div().text_color(theme::rgb(if low { theme::DELETED } else { theme::TEXT_MUTED })).child(format!("{} libres", human_size(*free)))),
                    )
                    .child(div().h(px(6.)).w_full().rounded(px(3.)).bg(theme::rgb(theme::HOVER)).child(div().h_full().w(gpui::relative(used)).rounded(px(3.)).bg(theme::rgb(if low { theme::DELETED } else { theme::INFO }))))
                    .child(div().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(format!("{} usados de {}", human_size(total - free), human_size(*total)))),
            );
        }
        row
    }

    fn row(&self, which: List, ix: usize, item: &Item, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (tag, id_open, id_ask, id_del) = match which {
            List::Clean => ("c", "c-open", "c-ask", "c-del"),
            List::Review => ("r", "r-open", "r-ask", "r-del"),
            List::Explore => ("x", "x-open", "x-ask", "x-del"),
        };
        let path = item.entry.path.clone();
        let title = match (which, item.kind) {
            (List::Explore, _) | (_, None) => item.entry.name(),
            (_, Some(k)) => k.label().to_string(),
        };
        let subtitle = if which == List::Explore { item.kind.map(|k| k.label().to_string()).unwrap_or_default() } else { path.display().to_string() };
        let delete_label = if item.deleting {
            "Borrando…".to_string()
        } else if item.armed.is_some() {
            format!("Confirmar ({})", human_size(item.entry.bytes))
        } else {
            match item.action() {
                Action::Delete => "Borrar".into(),
                Action::EmptyRecycleBin => "Vaciar Papelera".into(),
                Action::Trash | Action::Manual(_) => "A la Papelera".into(),
            }
        };
        let manual = match item.action() {
            Action::Manual(how) => Some(how),
            _ => None,
        };
        let enter = (which == List::Explore && item.entry.is_dir).then(|| path.clone());
        let (p_del, p_ask, p_open) = (path.clone(), path.clone(), path.clone());
        let mut col = div().flex().flex_col().gap(px(6.)).px(px(10.)).py(px(8.)).rounded(px(8.)).hover(|s| s.bg(theme::rgb(theme::HOVER))).child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().w(px(76.)).flex_none().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT)).child(human_size(item.entry.bytes)))
                .child(
                    div()
                        .id((tag, ix))
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .when(enter.is_some(), |d| d.cursor_pointer())
                        .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(13.)).text_color(theme::rgb(theme::TEXT)).child(title))
                        .when(!subtitle.is_empty(), |d| d.child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(subtitle)))
                        .when_some(enter, |d, p| d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.explore_to(p.clone(), cx)))),
                )
                .child(row_button((id_open, ix), id_open, "icons/finder.svg", "Abrir").on_click(move |_, _, _| crate::sys::reveal(&p_open)))
                .when(item.entry.is_dir, |d| d.child(row_button((id_ask, ix), id_ask, "icons/claude-spark.svg", if item.asking { "Preguntando…" } else { "Preguntar a Claude" }).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ask(p_ask.clone(), cx)))))
                .when(manual.is_none(), |d| d.child(if item.armed.is_some() || item.action() != Action::Trash {
                    primary_button((id_del, ix), delete_label).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.delete(p_del.clone(), cx))).into_any_element()
                } else {
                    row_button((id_del, ix), id_del, "icons/archive.svg", delete_label).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.delete(p_del.clone(), cx))).into_any_element()
                })),
        );
        if let Some(how) = manual {
            col = col.child(div().pl(px(86.)).text_size(px(11.5)).text_color(theme::rgb(theme::MODIFIED)).child(how));
        } else if which != List::Explore
            && item.armed.is_some()
            && let Some(k) = item.kind
        {
            col = col.child(div().pl(px(86.)).text_size(px(11.5)).text_color(theme::rgb(theme::TEXT_MUTED)).child(format!("{} Vuelve con: {}.", k.reason(), k.regenerate())));
        }
        if let Some(advice) = &item.advice {
            col = col.child(advice_block(advice));
        }
        col.into_any_element()
    }

    fn section(&self, which: List, title: String, empty: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        let items = self.list(which).to_vec();
        let mut d = div().flex().flex_col().gap(px(2.)).child(div().px(px(10.)).pt(px(14.)).pb(px(6.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(theme::TEXT_MUTED)).child(title));
        if items.is_empty() {
            d = d.child(div().px(px(10.)).text_size(px(12.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child(empty));
        }
        for (ix, item) in items.iter().enumerate() {
            d = d.child(self.row(which, ix, item, cx));
        }
        d
    }
}

/// [`button`] inside a wrapper carrying a per-row id (`button` takes a fixed one), so each row's
/// buttons keep their own click and hover state.
fn row_button(row_id: (&'static str, usize), id: &'static str, icon: &'static str, label: impl Into<gpui::SharedString>) -> gpui::Stateful<gpui::Div> {
    div().id(row_id).flex_none().child(button(id, icon, label))
}

fn advice_block(advice: &Result<Advice, String>) -> gpui::Div {
    let d = div().ml(px(86.)).p(px(10.)).rounded(px(8.)).flex().flex_col().gap(px(4.)).text_size(px(12.)).bg(theme::rgb(theme::SIDEBAR_BG)).border_1().border_color(theme::rgb(theme::BORDER));
    match advice {
        Err(e) => d.text_color(theme::rgb(theme::DELETED)).child(e.clone()),
        Ok(a) => {
            let (label, color) = match a.verdict {
                Verdict::Borrar => ("Claude: se puede borrar", theme::ADDED),
                Verdict::Revisar => ("Claude: revisa antes", theme::MODIFIED),
                Verdict::Conservar => ("Claude: mejor conservar", theme::DELETED),
            };
            d.child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::rgb(color)).child(label))
                .child(div().text_color(theme::rgb(theme::TEXT)).child(a.what.clone()))
                .child(div().text_color(theme::rgb(theme::TEXT_MUTED)).child(a.reason.clone()))
                .when(!a.regenerate.is_empty(), |d| d.child(div().text_color(theme::rgb(theme::TEXT_MUTED)).child(format!("Vuelve con: {}", a.regenerate))))
                .when(!a.command.is_empty(), |d| d.child(div().font_family(theme::MONO_FONT).text_color(theme::rgb(theme::INFO)).child(a.command.clone())))
        }
    }
}

impl Focusable for DiskSpacePage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiskSpacePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().id("disk-page").track_focus(&self.focus).size_full().flex().flex_col().bg(theme::rgb(theme::APP_BG));
        let clean_total: u64 = self.clean.iter().map(|i| i.entry.bytes).sum::<u64>() + self.small.1;
        let review_total: u64 = self.review.iter().map(|i| i.entry.bytes).sum();
        let status = if self.scanning {
            format!("Buscando… {} encontrados hasta ahora", human_size(clean_total + review_total))
        } else if self.scanned {
            format!("{} se pueden borrar · {} para revisar", human_size(clean_total), human_size(review_total))
        } else {
            "Toca una unidad para ver qué ocupa, o busca compilaciones, dependencias y cachés en todo el equipo.".into()
        };
        let header = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(24.))
            .py(px(16.))
            .border_b_1()
            .border_color(theme::rgb(theme::BORDER))
            .child(self.volumes_bar(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().text_size(px(12.5)).text_color(theme::rgb(theme::TEXT_MUTED)).child(status))
                    .when(self.freed > 0, |d| d.child(div().text_size(px(12.5)).text_color(theme::rgb(theme::ADDED)).child(format!("Liberado: {}", human_size(self.freed)))))
                    .child(primary_button("disk-scan", if self.scanning { "Buscando…" } else if self.scanned { "Buscar de nuevo" } else { "Buscar qué borrar" }).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.scan(cx)))),
            )
            .when_some(self.message.clone(), |d, m| d.child(div().text_size(px(12.)).text_color(theme::rgb(theme::MODIFIED)).child(m)));

        let mut body = div().flex().flex_col().px(px(14.)).pb(px(24.));
        if self.scanning || self.scanned {
            let small = if self.small.0 > 0 { format!(" (más {} carpetas pequeñas, {})", self.small.0, human_size(self.small.1)) } else { String::new() };
            body = body
                .child(self.section(List::Clean, format!("SE PUEDE BORRAR · VUELVE SOLO · {}{small}", human_size(clean_total)), "Nada por ahora.", cx))
                .child(self.section(List::Review, format!("REVISAR · VA A LA PAPELERA · {}", human_size(review_total)), "Nada por ahora.", cx));
        }
        let home = self.places.home.clone();
        let parent = self.explore_path.as_deref().and_then(Path::parent).map(Path::to_path_buf);
        body = body.child(
            div()
                .flex()
                .gap(px(8.))
                .px(px(10.))
                .pt(px(14.))
                .when_some(parent, |d, p| d.child(button("disk-up", "icons/chevron-up.svg", "Subir").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.explore_to(p.clone(), cx)))))
                .child(button("disk-home", "icons/folder.svg", "Mi carpeta de usuario").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.explore_to(home.clone(), cx)))),
        );
        body = match self.explore_path.clone() {
            Some(path) => body.child(self.section(List::Explore, format!("EXPLORAR · {}{}", path.display(), if self.exploring { " · midiendo…" } else { "" }), "Carpeta vacía.", cx)),
            None => body.child(div().px(px(10.)).pt(px(10.)).text_size(px(12.5)).text_color(theme::rgb(theme::TEXT_FAINT)).child("Toca una unidad arriba para ver qué carpetas ocupan más espacio.")),
        };
        root.child(header).child(div().id("disk-body").flex_1().min_h_0().overflow_y_scroll().child(body))
    }
}
