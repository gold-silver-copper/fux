//! The closed world of FORMAT.md §2, for the tests of `panes.rs` and `carrier.rs`: every name fux writes
//! is a row there, and in its own place. A session holds workspaces; a workspace panes; a pane the names of
//! its row in §2's tree, and its `main/` and `alt/` those of theirs. The dot-names fux makes are the
//! patterns §2 documents, each with what it holds: `.view.X/` (`ctl`, `cwd`, `N/` with its links, and
//! the picker's `.pick.X/` with them and `shown`), `.ui.X/` (a workspace), `.closed.X/` (`pane`), `.text.X`
//! (a file), `.F.new` (a name of that place, being written), and in CONFIG `lib/V/` and `lib/.V.X/` (the scripts). Any other dot-name
//! is a test's own scratch, and passed over: in a session and a workspace, and in a pane of a workspace
//! unless the check is `strict`. A pane of `.ui.X/` or `.closed.X/` has no scratch of a test's.

use std::fs;
use std::path::{Path, PathBuf};

const FORMAT: &str = include_str!("../../FORMAT.md");
/// What a viewer's folder holds, and each of its scripts' folders `N/`, as §2's tree has them.
const VIEW: [&str; 2] = ["ctl", "cwd"];
const LINKS: [&str; 5] = ["pane", "workspace", "session", "keys", "ctl"];
/// What the picker's folder for a key script, `.view.X/.pick.X/`, holds besides `LINKS`.
const SHOWN: &str = "shown";

/// The names of each place, from §2's tree.
struct World {
    pane: Vec<String>,
    screen: Vec<String>,
    lib: Vec<String>,
    wrong: Vec<String>,
}

/// What is wrong in a session (and in the config folder, if one is given): each name that is not
/// fux's in its place, by its path. `strict`: no pane has a test's scratch.
pub fn closed_world(session: &Path, config: Option<&Path>, strict: bool) -> Vec<String> {
    let mut world = match World::of(FORMAT) {
        Ok(world) => world,
        Err(why) => return vec![format!("FORMAT.md §2: {why}")],
    };
    for (name, path) in entries(session) {
        match name.as_str() {
            _ if !name.starts_with('.') => world.workspace(&path, strict),
            _ if made(&name, ".view.") => world.view(&path),
            _ if made(&name, ".ui.") => world.workspace(&path, true),
            _ if made(&name, ".closed.") => world.closed(&path),
            _ if made(&name, ".text.") => {
                if not_a(&path, fs::Metadata::is_file) {
                    world.stranger(&path, "a script's scratch that is no file");
                }
            }
            _ if [".view.", ".ui.", ".closed.", ".text."].iter().any(|dot| name.starts_with(dot)) => {
                world.stranger(&path, "a dot-name of fux's that mkdtemp did not make");
            }
            _ => {}
        }
    }
    if let Some(config) = config {
        world.config(config);
    }
    world.wrong
}

/// Whether a name is `PREFIX` and the six letters or digits of mkdtemp.
fn made(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|six| six.len() == 6 && six.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Whether a name is a sixel picture file `pic-N.sixel` (`N` decimal digits).
fn is_pic(name: &str) -> bool {
    name.strip_prefix("pic-")
        .and_then(|rest| rest.strip_suffix(".sixel"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The name a `.F.new` is being written for.
fn staged(name: &str) -> Option<&str> {
    name.strip_prefix('.').and_then(|name| name.strip_suffix(".new"))
}

/// Whether a name listed is something other than `is` says (a folder, a file; links followed). Only one
/// that is gone since it was listed, by both lookups, is passed over (a program may remove its own pane
/// while it is looked at); a dangling link, or anything in its place by the second lookup, is not.
fn not_a(path: &Path, is: fn(&fs::Metadata) -> bool) -> bool {
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    match fs::metadata(path) {
        Ok(metadata) => !is(&metadata),
        Err(e) if gone(&e) => fs::symlink_metadata(path).map_or_else(|e| !gone(&e), |metadata| !is(&metadata)),
        Err(_) => true,
    }
}

fn entries(dir: &Path) -> Vec<(String, PathBuf)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path())).collect()
}

impl World {
    /// The places' names, as the tree in FORMAT.md §2 lists them; and each dot-name pattern checked
    /// here is there too, or in §2's table.
    fn of(format: &str) -> Result<World, String> {
        let section = format.split("## 2.").nth(1).and_then(|rest| rest.split("## 3.").next()).ok_or("no §2")?;
        let tree = section.split("```").nth(1).ok_or("no tree")?;
        let pane = tree.split("PANE/").nth(1).and_then(|rest| rest.split("main/, alt/:").next()).ok_or("no PANE/")?;
        let pane = pane.split_whitespace().filter(|word| *word != ".F.new");
        let pane = pane.map(|word| word.split("->").next().unwrap_or(word).trim_end_matches(['|', '/']).to_string());
        let screen = tree.split("main/, alt/:").nth(1).and_then(|rest| rest.split('(').next()).ok_or("no main/")?;
        let lib = tree.split("lib/V/{").nth(1).and_then(|rest| rest.split('}').next()).ok_or("no lib/V/")?;
        let view = format!(".view.XXXXXX/{{{},N/{{{}}}}}", VIEW.join(","), LINKS.join(","));
        let pick = format!(".view.XXXXXX/.pick.XXXXXX/{{{},{SHOWN}}}", LINKS.join(","));
        let patterns =
            [view.as_str(), pick.as_str(), ".text.XXXXXX", ".closed.XXXXXX/pane/", "lib/.V.XXXXXX/", ".F.new"];
        if let Some(missing) = patterns.iter().find(|pattern| !tree.contains(**pattern)) {
            return Err(format!("the tree has no {missing}"));
        }
        if !section.contains("| `.ui.XXXXXX/` |") {
            return Err("no row .ui.XXXXXX/".into());
        }
        Ok(World {
            pane: pane.collect(),
            screen: screen.split_whitespace().map(String::from).collect(),
            lib: lib.split(',').map(String::from).collect(),
            wrong: Vec::new(),
        })
    }

    fn stranger(&mut self, path: &Path, what: &str) {
        self.wrong.push(format!("{}: {what}, not a row of FORMAT.md §2 in its place", path.display()));
    }

    /// A workspace (or a script's own, `.ui.X/`): its entries are panes.
    fn workspace(&mut self, dir: &Path, strict: bool) {
        if not_a(dir, fs::Metadata::is_dir) {
            return self.stranger(dir, "a file where a workspace would be");
        }
        for (_, path) in entries(dir).into_iter().filter(|(name, _)| !name.starts_with('.')) {
            self.pane(&path, strict);
        }
    }

    /// Whether `name` is a pane-level name from §2's tree (including `pic-N.sixel`).
    fn is_pane_name(&self, name: &str) -> bool {
        self.pane.iter().any(|row| row == name || (row == "pic-N.sixel" && is_pic(name)))
    }

    /// A pane: its rows, and those being written; and a test's scratch, unless `strict`.
    fn pane(&mut self, dir: &Path, strict: bool) {
        if not_a(dir, fs::Metadata::is_dir) {
            return self.stranger(dir, "a file where a pane would be");
        }
        for (name, path) in entries(dir) {
            match staged(&name) {
                Some(staged) if !self.is_pane_name(staged) => self.stranger(&path, "a staging name"),
                Some(_) => {}
                None if name.starts_with('.') && !strict => {}
                None if !self.is_pane_name(&name) => self.stranger(&path, "a name in a pane"),
                None if name == "main" || name == "alt" => self.screen(&path),
                None => {}
            }
        }
    }

    /// `main/` or `alt/`: its five files, and those being written.
    fn screen(&mut self, dir: &Path) {
        for (name, path) in entries(dir) {
            if !self.screen.iter().any(|row| row == staged(&name).unwrap_or(&name)) {
                self.stranger(&path, "a name in a screen's folder");
            }
        }
    }

    /// `.view.X/`: `ctl`, `cwd` (and it being written), and the folders `N/` of its scripts, with their
    /// links, and `.pick.X/` of a script the picker runs, with them and `shown`.
    fn view(&mut self, dir: &Path) {
        for (name, path) in entries(dir) {
            let pick = made(&name, ".pick.");
            let script = pick || name.bytes().all(|b| b.is_ascii_digit());
            if script && !not_a(&path, fs::Metadata::is_dir) {
                let known = |link: &str| LINKS.contains(&link) || (pick && link == SHOWN);
                for (link, path) in entries(&path).into_iter().filter(|(link, _)| !known(link)) {
                    self.stranger(&path, &format!("a name {link} in a key script's folder"));
                }
            } else if script || !VIEW.contains(&staged(&name).unwrap_or(&name)) {
                self.stranger(&path, "a name in a viewer's folder");
            }
        }
    }

    /// `.closed.X/`: the pane that was closed, and nothing else.
    fn closed(&mut self, dir: &Path) {
        for (name, path) in entries(dir) {
            match name.as_str() {
                "pane" => self.pane(&path, true),
                _ => self.stranger(&path, "a name in a closed pane's folder"),
            }
        }
    }

    /// CONFIG: `keys/` (the user's) and `lib/`, with its `V/` and `.V.X/` folders of scripts.
    fn config(&mut self, dir: &Path) {
        for (name, path) in entries(dir) {
            match name.as_str() {
                "keys" => {}
                "lib" => self.lib(&path),
                _ if name.starts_with('.') => {}
                _ => self.stranger(&path, "a name in the config folder"),
            }
        }
    }

    fn lib(&mut self, dir: &Path) {
        // V: the crate's version, `-`, 8 hex digits.
        let version = |v: &str| {
            let hash = v.strip_prefix(env!("CARGO_PKG_VERSION")).and_then(|rest| rest.strip_prefix('-'));
            hash.is_some_and(|hash| hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        };
        for (name, path) in entries(dir) {
            let staging = name.strip_prefix('.').and_then(|name| name.rsplit_once('.'));
            let staging = staging.filter(|(v, six)| version(v) && made(&format!(".{six}"), "."));
            if !version(&name) && staging.is_none() {
                self.stranger(&path, "a name in lib/");
                continue;
            }
            let strangers: Vec<_> =
                entries(&path).into_iter().filter(|(script, _)| !self.lib.contains(script)).collect();
            for (script, path) in strangers {
                self.stranger(&path, &format!("a script {script} that lib/V does not have"));
            }
        }
    }
}
