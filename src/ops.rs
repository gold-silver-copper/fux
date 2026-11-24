//! What one round of the holder changed, as text a script can read the way it reads `marks`.
//! The file is `ops`: a tail of rounds, oldest first, each the even `generation` it ended on
//! and then one fact a line. A carrier that has the round before the tail's first applies
//! every later round; one that does not walks the folder once. The holder writes it last in
//! the round, before `generation` becomes even. A line that is not this grammar is not a tail:
//! the reader treats the file as absent.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// How many rounds the tail keeps, and how many bytes the file may be.
pub const ROUNDS: usize = 16;
pub const MAX: usize = 32 << 10;

/// One thing a round did to the pane. Names are fux names: no blank, so a line splits on blanks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Bytes `[0, at)` are the file the previous round left; the file is now `len` bytes.
    /// A reader whose copy is longer than `at` cuts it there first.
    Append { name: String, at: u64, len: u64 },
    /// The file `from` as the previous line left it is now `to` (a file there is replaced).
    Rename { from: String, to: String },
    /// `name` is a new file, whole.
    Replace(String),
    /// The link `name` leads to `to`.
    Link { name: String, to: String },
    /// A folder was made.
    Folder(String),
    /// A FIFO was made.
    Fifo(String),
    /// It is gone. A folder takes what is in it.
    Remove(String),
}

/// One even generation and what it changed, in the order the holder did it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    pub generation: u64,
    pub changes: Vec<Change>,
}

fn part(name: &str) -> bool {
    let letter = |b: u8| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-';
    !name.is_empty() && name.len() <= 64 && !name.starts_with('.') && name.bytes().all(letter)
}

fn name_ok(name: &str) -> bool {
    let mut parts = name.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(a), None, _) => part(a),
        (Some(a), Some(b), None) => part(a) && part(b),
        _ => false,
    }
}

impl Change {
    fn line(&self) -> String {
        match self {
            Change::Append { name, at, len } => format!("append {name} {at} {len}"),
            Change::Rename { from, to } => format!("rename {from} {to}"),
            Change::Replace(name) => format!("replace {name}"),
            Change::Link { name, to } => format!("link {name} {to}"),
            Change::Folder(name) => format!("folder {name}"),
            Change::Fifo(name) => format!("fifo {name}"),
            Change::Remove(name) => format!("remove {name}"),
        }
    }

    /// The file this fact is about, the one a later fact of the same round may coalesce with.
    pub fn name(&self) -> &str {
        match self {
            Change::Append { name, .. }
            | Change::Replace(name)
            | Change::Folder(name)
            | Change::Fifo(name)
            | Change::Remove(name)
            | Change::Link { name, .. }
            | Change::Rename { from: name, .. } => name,
        }
    }
}

/// The tail as the holder writes it. Empty when there is no round.
pub fn render(rounds: &[Round]) -> String {
    let mut out = String::new();
    for round in rounds {
        out.push_str(&round.generation.to_string());
        out.push('\n');
        for change in &round.changes {
            out.push_str(&change.line());
            out.push('\n');
        }
    }
    out
}

/// Drops the oldest rounds until the tail is within [`ROUNDS`] and [`MAX`]. The newest stays,
/// even when it alone is past the byte bound: a reader then treats the file as absent.
pub fn bound(rounds: &mut Vec<Round>) -> String {
    while rounds.len() > ROUNDS {
        rounds.remove(0);
    }
    let mut text = render(rounds);
    while text.len() > MAX && rounds.len() > 1 {
        rounds.remove(0);
        text = render(rounds);
    }
    text
}

fn parse_change(line: &str) -> Option<Change> {
    let mut words = line.split(' ');
    let verb = words.next()?;
    let name = words.next()?;
    if !name_ok(name) {
        return None;
    }
    let change = match verb {
        "append" => {
            let at = words.next()?.parse().ok()?;
            let len = words.next()?.parse().ok()?;
            if at > len {
                return None;
            }
            Change::Append { name: name.to_string(), at, len }
        }
        "rename" => {
            let to = words.next()?;
            if !name_ok(to) || to == name {
                return None;
            }
            Change::Rename { from: name.to_string(), to: to.to_string() }
        }
        "replace" => Change::Replace(name.to_string()),
        "folder" => Change::Folder(name.to_string()),
        "fifo" => Change::Fifo(name.to_string()),
        "remove" => Change::Remove(name.to_string()),
        "link" => {
            let to = words.next()?;
            if !part(to) {
                return None;
            }
            Change::Link { name: name.to_string(), to: to.to_string() }
        }
        _ => return None,
    };
    words.next().is_none().then_some(change)
}

/// The rounds in `text`, oldest first. None when a line is not the grammar, a generation is
/// not an even number of 2 or more, or a generation does not follow the one before it.
pub fn parse(text: &str) -> Option<Vec<Round>> {
    let mut rounds = Vec::new();
    let mut current: Option<Round> = None;
    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        if let Ok(generation) = line.parse::<u64>() {
            if generation < 2 || generation % 2 != 0 || rounds.len() >= ROUNDS {
                return None;
            }
            if let Some(round) = current.replace(Round { generation, changes: Vec::new() }) {
                if generation != round.generation.wrapping_add(2) {
                    return None;
                }
                rounds.push(round);
            }
            continue;
        }
        let round = current.as_mut()?;
        if round.changes.len() >= 256 {
            return None;
        }
        round.changes.push(parse_change(line)?);
    }
    if let Some(round) = current {
        rounds.push(round);
    }
    (!rounds.is_empty()).then_some(rounds)
}

/// The tail in the pane's `ops`, if the file is there and is this grammar and within [`MAX`].
pub fn read(dir: &Path) -> Option<Vec<Round>> {
    let file = File::open(dir.join("ops")).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > MAX {
        return None;
    }
    parse(std::str::from_utf8(&bytes).ok()?)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_tail_renders_and_parses() {
        let text = "\
2
append history 0 10
rename history history.1
replace main/screen
link shown main
folder alt
fifo in
remove alt
4
append history 0 4
";
        let rounds = parse(text).expect("parses");
        assert_eq!(render(&rounds), text);
        assert_eq!(rounds.len(), 2);
        assert_eq!(rounds[1].generation, 4);
    }

    #[test]
    fn a_line_that_is_not_the_grammar_is_no_tail() {
        assert!(parse("2\nnope\n").is_none());
        assert!(parse("3\n").is_none());
        assert!(parse("2\nappend history 5 4\n").is_none());
        assert!(parse("2\nrename history history\n").is_none());
        assert!(parse("2\nlink shown ../x\n").is_none());
        assert!(parse("2\n4\n6\n").is_some());
        assert!(parse("2\n6\n").is_none());
    }
}
