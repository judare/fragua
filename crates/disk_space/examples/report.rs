//! `cargo run -p disk_space --example report -- <project roots…>`: what the Disk space page
//! would list, printed. Measures only; deletes nothing.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use disk_space::{human_size, rules::Places, scan};

fn main() {
    let roots: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let cancel = AtomicBool::new(false);
    let mut found = Vec::new();
    scan::find_known(&Places::current(), &cancel, |f| found.push(f));
    scan::find_in_projects(&roots, 4, &cancel, |f| found.push(f));
    found.sort_by(|a, b| b.entry.bytes.cmp(&a.entry.bytes));
    for f in &found {
        println!("{:>9}  {:?}  {}  {}", human_size(f.entry.bytes), f.safety(), f.kind.label(), f.entry.path.display());
    }
    println!("{:>9}  total", human_size(found.iter().map(|f| f.entry.bytes).sum()));
}
