//! What a round of a pane's holder changed, as the holder writes it in the
//! pane's `ops` file: text, one thing a line, a tail of rounds each under a
//! `round GENERATION` line naming the even `generation` that round ends at.
//! A carrier (koh) reads this and the files themselves, and needs no stamp,
//! no hash and no walk of the folder to send exactly what changed. A script
//! reads it as it reads `marks`.
//!
//! ```text
//! round 42
//! append history 4096 4200
//! rename history history.1
//! replace main/screen
//! link shown alt
//! replace ops
//! ```
//!
//! `append NAME AT LEN` says the file's first `AT` bytes are as the round
//! before left them (a resize that took rows back cut it to `AT` first),
//! and it is now `LEN` bytes: what a reader lacks is `AT..LEN`.

/// The most of `ops` a holder keeps: whole rounds are dropped from its head
/// past this, the newest always kept whole.
pub const OPS_MAX: usize = 64 << 10;

/// One thing a round did to the pane's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// The file was written anew (put together beside its name, then given it).
    Replace(String),
    /// The file was cut back to `at` bytes and written from there: it is now `len`.
    Append { name: String, at: u64, len: u64 },
    /// The file `from` was given the name `to` (what had that name is gone).
    Rename { from: String, to: String },
    /// The link `name` was turned to lead to `to`.
    Link { name: String, to: String },
    /// A folder was made.
    Folder(String),
    /// A FIFO was made.
    Fifo(String),
    /// It is gone: a folder with what is in it.
    Remove(String),
}

/// One round of the holder's writing: the even `generation` it ends at, and what it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round {
    pub generation: u64,
    pub ops: Vec<Op>,
}

impl Op {
    /// The line of `ops` that says this.
    pub fn line(&self) -> String {
        match self {
            Op::Replace(name) => format!("replace {name}"),
            Op::Append { name, at, len } => format!("append {name} {at} {len}"),
            Op::Rename { from, to } => format!("rename {from} {to}"),
            Op::Link { name, to } => format!("link {name} {to}"),
            Op::Folder(name) => format!("folder {name}"),
            Op::Fifo(name) => format!("fifo {name}"),
            Op::Remove(name) => format!("remove {name}"),
        }
    }

    fn parsed(line: &str) -> Option<Op> {
        let mut words = line.split(' ');
        let name = |word: Option<&str>| word.filter(|w| !w.is_empty()).map(str::to_string);
        Some(match words.next()? {
            "replace" => Op::Replace(name(words.next())?),
            "append" => Op::Append {
                name: name(words.next())?,
                at: words.next()?.parse().ok()?,
                len: words.next()?.parse().ok()?,
            },
            "rename" => Op::Rename { from: name(words.next())?, to: name(words.next())? },
            "link" => Op::Link { name: name(words.next())?, to: name(words.next())? },
            "folder" => Op::Folder(name(words.next())?),
            "fifo" => Op::Fifo(name(words.next())?),
            "remove" => Op::Remove(name(words.next())?),
            _ => return None,
        })
    }
}

/// The rounds an `ops` file's text holds, oldest first. None where a line is
/// none of its lines: a reader that cannot read it takes the folder whole.
pub fn rounds(text: &str) -> Option<Vec<Round>> {
    rounds_since(text, 0)
}

/// The rounds of an `ops` file's text after the generation `after`, oldest first:
/// what a reader at `after` lacks. Earlier rounds are passed over unread past their
/// `round` lines, so a look costs the rounds it lacks, not the tail that is kept.
pub fn rounds_since(text: &str, after: u64) -> Option<Vec<Round>> {
    let mut rounds: Vec<Round> = Vec::new();
    let mut wanted = false;
    for line in text.lines() {
        if let Some(number) = line.strip_prefix("round ") {
            let generation: u64 = number.parse().ok()?;
            wanted = generation > after;
            if wanted {
                rounds.push(Round { generation, ops: Vec::new() });
            }
        } else if wanted {
            rounds.last_mut()?.ops.push(Op::parsed(line)?);
        }
    }
    Some(rounds)
}
