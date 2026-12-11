//! `cargo run -p disk_space --example advice_prompt -- <folder>`: prints the prompt the
//! "Preguntar a Claude" button sends (pipe it to `claude -p` to try the answer).

use std::sync::atomic::AtomicBool;

fn main() {
    let path = std::env::args().nth(1).expect("folder");
    let s = disk_space::advice::summarize(std::path::Path::new(&path), &AtomicBool::new(false));
    print!("{}", disk_space::advice::prompt(&s, if cfg!(windows) { "Windows" } else { "macOS" }, std::time::SystemTime::now()));
}
