//! Embeds the scripts of `lib/` that `fux lib` installs, by name: `$OUT_DIR/lib.rs` is a list
//! `&[(name, bytes)]`, sorted by name. With one of them not there (or `lib/` not readable), there is no build.
use std::fmt::Write as _;

/// The scripts of FORMAT.md §2's `lib/V/`, sorted by name.
const SCRIPTS: [&str; 5] = ["close", "held", "here", "menu", "text"];

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("lib");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut list = String::from("&[\n");
    for name in SCRIPTS {
        let path = dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        match std::fs::metadata(&path) {
            Ok(file) if file.is_file() => {}
            Ok(_) => fail(&format!("{}: not a file, and `fux lib` installs it", path.display())),
            Err(e) => fail(&format!("{}: {e}, and `fux lib` installs it", path.display())),
        }
        let _ = writeln!(list, "    ({name:?}, include_bytes!({:?})),", path.display().to_string());
    }
    list.push(']');
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("lib.rs");
    if let Err(e) = std::fs::write(&out, list) {
        fail(&format!("cannot write {}: {e}", out.display()));
    }
}

fn fail(why: &str) -> ! {
    println!("cargo:warning={why}");
    eprintln!("{why}");
    std::process::exit(1)
}
