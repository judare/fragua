//! `cargo run -p disk_space --example top -- <folder> [n]`: the n biggest entries of a folder,
//! like the Explorar list. Measures only.

use std::sync::atomic::AtomicBool;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("folder");
    let n: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(15);
    let list = disk_space::scan::children(std::path::Path::new(&dir), &AtomicBool::new(false), |_| {});
    for e in list.iter().take(n) {
        println!("{:>9}  {}", disk_space::human_size(e.bytes), e.name());
    }
    println!("{:>9}  total", disk_space::human_size(list.iter().map(|e| e.bytes).sum()));
}
