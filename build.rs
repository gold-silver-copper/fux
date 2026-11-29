//! Embeds every file of `lib/`, the scripts `fux lib` installs, by name: `$OUT_DIR/lib.rs` is a list
//! `&[(name, bytes)]`, sorted by name.
use std::fmt::Write as _;

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lib");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    let mut list = String::from("&[\n");
    for name in names {
        println!("cargo:rerun-if-changed={}", dir.join(&name).display());
        let _ = writeln!(list, "    ({name:?}, include_bytes!({:?})),", dir.join(&name).display().to_string());
    }
    list.push(']');
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("lib.rs");
    if let Err(e) = std::fs::write(&out, list) {
        println!("cargo:warning=cannot write {}: {e}", out.display());
        std::process::exit(1);
    }
}
