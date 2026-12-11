//! Asking Claude about a folder no rule recognises: [`prompt`], answered with a small JSON
//! object.
//!
//! Prompts carry metadata only: paths, sizes, counts and dates. No file is read.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use serde::Deserialize;

use crate::human_size;
use crate::scan::{self, Entry};

/// What Claude thinks of a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Safe to remove: it comes back or is junk.
    Borrar,
    /// Depends on the user: look before removing.
    Revisar,
    /// Keep it: user data, an installed program, something the system needs.
    Conservar,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Advice {
    pub verdict: Verdict,
    /// What the folder is, in a sentence or two.
    pub what: String,
    /// Why that verdict.
    pub reason: String,
    /// How to get it back if removed (empty when it doesn't come back).
    #[serde(default)]
    pub regenerate: String,
    /// A safer command than deleting by hand, when the tool has one (`pip cache purge`).
    #[serde(default)]
    pub command: String,
}

/// What the prompt says about a folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub folder: Entry,
    pub biggest: Vec<Entry>,
    /// `(extension, files)`, most common first.
    pub extensions: Vec<(String, u64)>,
}

/// Measure `path` and its biggest children for the prompt.
pub fn summarize(path: &Path, cancel: &AtomicBool) -> Summary {
    let mut biggest = scan::children(path, cancel, |_| {});
    let folder_bytes = biggest.iter().map(|e| e.bytes).sum();
    let files = biggest.iter().map(|e| e.files).sum();
    let newest = biggest.iter().filter_map(|e| e.newest).max();
    let extensions = extensions(path, 4000);
    biggest.truncate(15);
    Summary { folder: Entry { path: path.to_path_buf(), bytes: folder_bytes, files, is_dir: true, newest }, biggest, extensions }
}

/// Extensions of the first `limit` files found under `dir`.
fn extensions(dir: &Path, limit: usize) -> Vec<(String, u64)> {
    let mut counts: HashMap<String, u64> = HashMap::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                let ext = e.path().extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_else(|| "(sin extensión)".into());
                *counts.entry(ext).or_default() += 1;
                seen += 1;
                if seen >= limit {
                    stack.clear();
                    break;
                }
            }
        }
    }
    let mut v: Vec<_> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(10);
    v
}

fn age(t: Option<SystemTime>, now: SystemTime) -> String {
    match t.and_then(|t| now.duration_since(t).ok()) {
        Some(d) => format!("hace {} días", d.as_secs() / 86_400),
        None => "desconocida".into(),
    }
}

/// `path` with the home folder written as `~`, so the user's name doesn't go in the prompt.
fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() && rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) if !home.as_os_str().is_empty() => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        _ => path.display().to_string(),
    }
}

/// The prompt for `claude -p`. `os` is shown to Claude ("Windows", "macOS", …); paths under
/// `home` are written from `~`.
pub fn prompt(s: &Summary, os: &str, home: &Path, now: SystemTime) -> String {
    let mut p = String::new();
    p.push_str("Eres un asistente que ayuda a liberar espacio en disco sin perder nada importante.\n");
    p.push_str(&format!("Sistema operativo: {os}.\n\n"));
    p.push_str(&format!("Carpeta: {}\n", tilde(&s.folder.path, home)));
    p.push_str(&format!("Tamaño: {} en {} archivos. Última modificación: {}.\n\n", human_size(s.folder.bytes), s.folder.files, age(s.folder.newest, now)));
    p.push_str("Lo que más ocupa dentro:\n");
    for e in &s.biggest {
        p.push_str(&format!("- {}{} — {} ({} archivos, modificado {})\n", e.name(), if e.is_dir { "/" } else { "" }, human_size(e.bytes), e.files, age(e.newest, now)));
    }
    if !s.extensions.is_empty() {
        p.push_str("\nTipos de archivo más comunes: ");
        p.push_str(&s.extensions.iter().map(|(x, n)| format!("{x} ({n})")).collect::<Vec<_>>().join(", "));
        p.push('\n');
    }
    p.push_str(
        "\nSolo tienes estos datos (no leas ni abras archivos). Responde ÚNICAMENTE con un objeto JSON, sin texto antes ni después:\n\
{\"verdict\": \"borrar\" | \"revisar\" | \"conservar\", \"what\": \"qué es esta carpeta\", \"reason\": \"por qué\", \"regenerate\": \"cómo vuelve si se borra, o vacío\", \"command\": \"comando oficial para limpiarla si existe (p. ej. pip cache purge), o vacío\"}\n\
Usa \"borrar\" solo si es caché, salida de compilación, temporales o basura que se recrea sola. \
Usa \"conservar\" para datos personales, proyectos, programas instalados o cosas del sistema. \
Si dudas, \"revisar\". Escribe en español, frases cortas.\n",
    );
    p
}

/// The advice in Claude's answer: the first `{…}` object that parses.
pub fn parse(text: &str) -> Option<Advice> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end < start {
        return None;
    }
    serde_json::from_str(&text[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::time::Duration;

    #[test]
    fn parse_accepts_fenced_or_bare_json() {
        let a = parse("```json\n{\"verdict\":\"borrar\",\"what\":\"Caché de pip\",\"reason\":\"Se vuelve a bajar\",\"command\":\"pip cache purge\"}\n```").unwrap();
        assert_eq!(a.verdict, Verdict::Borrar);
        assert_eq!(a.command, "pip cache purge");
        assert_eq!(a.regenerate, "");
        assert_eq!(parse(r#"{"verdict":"conservar","what":"Fotos","reason":"Personales"}"#).unwrap().verdict, Verdict::Conservar);
        assert!(parse("No sé").is_none());
        assert!(parse(r#"{"verdict":"quemar","what":"","reason":""}"#).is_none());
    }

    #[test]
    fn prompt_lists_biggest_entries_and_never_contents() {
        let t = TestDir::new();
        t.file("cache/blob.bin", 4096);
        t.file("cache/secret.txt", 10);
        t.file("notes.txt", 10);
        let s = summarize(t.path(), &AtomicBool::new(false));
        assert_eq!(s.folder.files, 3);
        assert_eq!(s.biggest[0].name(), "cache");
        assert!(s.extensions.contains(&("txt".to_string(), 2)));
        let p = prompt(&s, "Windows", t.path(), SystemTime::now() + Duration::from_secs(3 * 86_400));
        assert!(p.contains("Carpeta: ~\n"), "home written as ~");
        let p2 = prompt(&s, "macOS", t.path().parent().unwrap(), SystemTime::now());
        assert!(p2.contains(&format!("Carpeta: ~{}{}\n", std::path::MAIN_SEPARATOR, t.path().file_name().unwrap().to_string_lossy())));
        assert!(!p2.contains(&t.path().parent().unwrap().display().to_string()));
        assert!(p.contains("- cache/"));
        assert!(p.contains("hace 3 días"));
        assert!(p.contains("txt (2)"));
        assert!(!p.contains("xxxxxxxxxx"), "file bytes never reach the prompt");
    }
}
