//! What each round of writing changed in a pane's folder: one plain-text file (`changes`) holding
//! a bounded tail of recent rounds, written right before `generation` turns even. A carrier reads
//! it instead of walking the folder, hashing files or searching for renames; a script reads it as
//! plain lines.

use std::collections::VecDeque;
use std::fmt::Write as _;

/// The file in a pane's folder that records recent rounds' changes.
pub const FILE: &str = "changes";
/// How many rounds of changes are kept at most, and the byte cap on the file (the newest round
/// is always kept).
pub const MAX_ROUNDS: usize = 64;
pub const MAX_BYTES: usize = 16 << 10;

/// One change the holder made to the pane's folder within a round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Folder(String),
    Fifo(String),
    Link { name: String, to: String },
    Replace(String),
    /// Bytes `[0, at)` of `name` are unchanged from before the round; bytes `[at, len)` are new
    /// (when `at` is less than the previous length, the file was cut back to `at` first).
    Append { name: String, at: u64, len: u64 },
    Rename { from: String, to: String },
    Remove(String),
}

/// One published round: its even `generation` number and the ops that produced it from the round before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round {
    pub generation: u64,
    pub ops: Vec<Op>,
}

/// Formats one round as plain text lines ending in `\n`.
pub fn format_round(generation: u64, ops: &[Op]) -> String {
    let mut out = String::with_capacity(16 + ops.len() * 24);
    let _ = writeln!(out, "{generation}");
    for op in ops {
        match op {
            Op::Folder(name) => _ = writeln!(out, "folder {name}"),
            Op::Fifo(name) => _ = writeln!(out, "fifo {name}"),
            Op::Link { name, to } => _ = writeln!(out, "link {name} {to}"),
            Op::Replace(name) => _ = writeln!(out, "replace {name}"),
            Op::Append { name, at, len } => _ = writeln!(out, "append {name} {at} {len}"),
            Op::Rename { from, to } => _ = writeln!(out, "rename {from} {to}"),
            Op::Remove(name) => _ = writeln!(out, "remove {name}"),
        }
    }
    out
}

/// Parses a `changes` file into its rounds in order. None if empty or malformed.
pub fn parse(text: &str) -> Option<Vec<Round>> {
    let mut rounds: Vec<Round> = Vec::new();
    for line in text.lines() {
        let mut parts = line.split(' ');
        let first = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty()
            && let Ok(generation) = first.parse::<u64>()
        {
            if generation < 2 || !generation.is_multiple_of(2) {
                return None;
            }
            if rounds.last().is_some_and(|last| generation <= last.generation) {
                return None;
            }
            rounds.push(Round { generation, ops: Vec::new() });
            continue;
        }
        let round = rounds.last_mut()?;
        let op = match (first, rest.as_slice()) {
            ("folder", [name]) if !name.is_empty() => Op::Folder((*name).into()),
            ("fifo", [name]) if !name.is_empty() => Op::Fifo((*name).into()),
            ("link", [name, to]) if !name.is_empty() && !to.is_empty() => {
                Op::Link { name: (*name).into(), to: (*to).into() }
            }
            ("replace", [name]) if !name.is_empty() => Op::Replace((*name).into()),
            ("append", [name, at, len]) if !name.is_empty() => {
                Op::Append { name: (*name).into(), at: at.parse().ok()?, len: len.parse().ok()? }
            }
            ("rename", [from, to]) if !from.is_empty() && !to.is_empty() => {
                Op::Rename { from: (*from).into(), to: (*to).into() }
            }
            ("remove", [name]) if !name.is_empty() => Op::Remove((*name).into()),
            _ => return None,
        };
        round.ops.push(op);
    }
    (!rounds.is_empty()).then_some(rounds)
}

/// Bounded tail of formatted rounds kept by the holder.
#[derive(Default)]
pub(crate) struct Tail {
    rounds: VecDeque<String>,
    bytes: usize,
}

impl Tail {
    /// Returns the full `changes` file text with `entry` appended (trimmed to `MAX_ROUNDS` and
    /// `MAX_BYTES`, always keeping `entry`), without mutating the tail until `commit`.
    pub(crate) fn preview(&self, entry: &str) -> String {
        let mut drop_n = 0;
        let mut total = self.bytes + entry.len();
        let count = self.rounds.len() + 1;
        for old in &self.rounds {
            if count - drop_n <= MAX_ROUNDS && total <= MAX_BYTES {
                break;
            }
            total = total.saturating_sub(old.len());
            drop_n += 1;
        }
        let mut out = String::with_capacity(total);
        for old in self.rounds.iter().skip(drop_n) {
            out.push_str(old);
        }
        out.push_str(entry);
        out
    }

    /// Commits `entry` after `changes` and `generation` were written.
    pub(crate) fn commit(&mut self, entry: String) {
        self.bytes += entry.len();
        self.rounds.push_back(entry);
        while self.rounds.len() > 1 && (self.rounds.len() > MAX_ROUNDS || self.bytes > MAX_BYTES) {
            if let Some(old) = self.rounds.pop_front() {
                self.bytes = self.bytes.saturating_sub(old.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_tail_bounds() {
        let ops = vec![
            Op::Fifo("in".into()),
            Op::Folder("main".into()),
            Op::Rename { from: "history".into(), to: "history.1".into() },
            Op::Append { name: "history.1".into(), at: 4096, len: 4200 },
            Op::Replace("main/screen".into()),
            Op::Link { name: "shown".into(), to: "main".into() },
            Op::Remove("alt".into()),
        ];
        let mut tail = Tail::default();
        for n in 1..=80u64 {
            let entry = format_round(n * 2, &ops);
            let text = tail.preview(&entry);
            tail.commit(entry);
            let parsed = parse(&text);
            assert!(parsed.is_some());
            if let Some(parsed) = parsed {
                assert!(parsed.len() <= MAX_ROUNDS);
                assert!(text.len() <= MAX_BYTES);
                assert_eq!(parsed.last().map(|r| r.generation), Some(n * 2));
                assert_eq!(parsed.last().map(|r| r.ops.as_slice()), Some(ops.as_slice()));
            }
        }
        assert!(parse("").is_none());
        assert!(parse("3\nreplace a\n").is_none());
        assert!(parse("4\n2\n").is_none());
        assert!(parse("2\nbogus a\n").is_none());
    }
}
