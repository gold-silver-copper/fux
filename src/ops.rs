//! A holder's latest committed round, in the `ops` file next to `generation`.

use std::io::Read;
use std::path::Path;

/// Maximum size of a round description (128 operations plus four history tails).
pub const MAX: usize = 8 << 10;

/// Reads the pane's publication number (odd while the holder writes).
pub fn generation(dir: &Path) -> Option<u64> {
    let mut text = String::new();
    crate::sys::open_regular(dir.join("generation")).ok()?.take(32).read_to_string(&mut text).ok()?;
    text.trim().parse().ok()
}

/// Reads a round description. The caller checks `generation` around all its reads.
pub fn read(dir: &Path) -> Option<String> {
    let mut text = String::new();
    crate::sys::open_regular(dir.join("ops")).ok()?.take((MAX + 1) as u64).read_to_string(&mut text).ok()?;
    (text.len() <= MAX).then_some(text)
}

/// An operation against the preceding even generation. `Tail` cuts the old file at `at`
/// and copies the rest from that offset in the final file (possibly no bytes).
pub enum Op<'a> {
    Put(&'a str),
    Tail(&'a str, u64),
    Move(&'a str, &'a str),
    Folder(&'a str),
    Link(&'a str, &'a str),
    Remove(&'a str),
}

impl<'a> Op<'a> {
    pub fn parse(line: &'a str) -> Option<Self> {
        let mut words = line.split_ascii_whitespace();
        let (verb, name) = (words.next()?, words.next()?);
        let op = match verb {
            "put" => Self::Put(name),
            "tail" => Self::Tail(name, words.next()?.parse().ok()?),
            "move" => Self::Move(name, words.next()?),
            "folder" => Self::Folder(name),
            "link" => Self::Link(name, words.next()?),
            "remove" => Self::Remove(name),
            _ => return None,
        };
        words.next().is_none().then_some(op)
    }
}
