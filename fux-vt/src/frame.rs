//! What changed on a terminal's screen, told as the bytes that show it on another (`Term::frame`).

use crate::grid::{Cell, Row};
use crate::width::{Joiner, spread, width};
use crate::{CursorShape, Links, Modes, MouseMode, Style, Term};
use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt::Write as _;

impl Term {
    /// The bytes that bring a terminal of `size` (columns, rows) shown `sent` (what the last of these said,
    /// then made what this one says now) to show the screen shown here: the rows that differ, the cursor, its
    /// shape and whether it is shown, the input modes (`Modes`: the keypad by `ESC =` and `ESC >`, the
    /// keyboard flags assigned to the entry on top of the stack, which its holder pushed for this), all at
    /// once (synchronized output); none, if nothing differs. A row is printed from its first column (`print`:
    /// its CHA, its U+200B, its links each ended at the row's end, a cluster a terminal not joining it draws
    /// past the row's end as its first character), and erased past its last cell to the terminal's edge in
    /// the default pen (EL). A terminal smaller than the screen is told the part of it that it has room for (a
    /// wide character the edge cuts is not told), the cursor kept on it; on a larger one, what is outside the
    /// screen is erased. Nothing else is said, so nothing of the terminal's user is taken: no colour, title,
    /// tab stop, scroll region, character set, reset or scroll; nor anything the program asked of the terminal
    /// that is not the screen's (the bell, the clipboard, images). Of a terminal of which nothing is known
    /// (`Frame::default()`) every row and mode is told. Autowrap is not touched: no row is printed past the
    /// terminal's edge, so none scrolls it. A `sent` of another size, or of a screen of another height, is told
    /// as one of which nothing is known.
    pub fn frame(&self, sent: &mut Frame, size: (usize, usize)) -> Vec<u8> {
        // (All of it in one synchronized update, ended below: none, if nothing is in it.)
        let (screen, mut out) = (&self.screen, String::from("\x1b[?2026h"));
        let (grid, links, (cols, rows)) = (&screen.buffer().grid, &screen.links, size);
        let mut was = sent.0.take().filter(|was| was.size == size && was.height == grid.len());
        let mut style = None;
        for (y, row) in grid.iter().enumerate().take(rows) {
            match was.as_mut().and_then(|was| was.rows.get_mut(y)) {
                Some(old) if same(old, row, links) => continue,
                Some(old) => *old = Shot::of(row, links),
                None => {}
            }
            let style = style.get_or_insert_with(|| {
                out.push_str("\x1b[m");
                Style::default()
            });
            // (The cells it has room for: not a wide character's first half, its second cut off.)
            let end = used(row.cells()).min(cols);
            let end = end.saturating_sub(usize::from(row.cells().get(end).is_some_and(Cell::is_tail)));
            let _ = write!(out, "\x1b[{};1H", y + 1);
            let odd = print(row, end, cols.min(row.len()), style, links, &mut out);
            if end < cols {
                pen(style, Style::default(), &mut out);
                if odd {
                    let _ = write!(out, "\x1b[{}G", end + 1);
                }
                out.push_str("\x1b[K");
            }
        }
        for y in (grid.len()..rows).filter(|_| was.is_none()) {
            let style = style.get_or_insert_with(|| {
                out.push_str("\x1b[m");
                Style::default()
            });
            pen(style, Style::default(), &mut out);
            let _ = write!(out, "\x1b[{};1H\x1b[K", y + 1);
        }
        let mut modes = screen.modes();
        let mut old = was.as_ref().map(|was| was.modes);
        let olds = old.as_mut().map(|old| old.switches().map(|(.., on)| *on));
        for (i, (mode, _, on)) in modes.switches().into_iter().enumerate() {
            if olds.and_then(|olds| olds.get(i).copied()) != Some(*on) {
                let _ = match mode {
                    66 => out.write_str(if *on { "\x1b=" } else { "\x1b>" }),
                    _ => write!(out, "\x1b[?{mode}{}", if *on { 'h' } else { 'l' }),
                };
            }
        }
        if old.map(|old| old.mouse) != Some(modes.mouse) {
            let off = old.map_or(MouseMode::ALL.map(MouseMode::number), |old| [old.mouse.number(), None, None, None]);
            off.iter().flatten().for_each(|mode| _ = write!(out, "\x1b[?{mode}l"));
            if let Some(mode) = modes.mouse.number() {
                let _ = write!(out, "\x1b[?{mode}h");
            }
        }
        if old.map(|old| old.keys) != Some(modes.keys) {
            let _ = write!(out, "\x1b[={};1u", modes.keys);
        }
        let look = (screen.cursor_shown, screen.cursor_shape);
        if was.as_ref().map(|was| was.look.0) != Some(look.0) {
            let _ = write!(out, "\x1b[?25{}", if look.0 { 'h' } else { 'l' });
        }
        if was.as_ref().map(|was| was.look.1) != Some(look.1) {
            let _ = write!(out, "\x1b[{} q", look.1.number());
        }
        let last = |n: usize| n.saturating_sub(1);
        let (high, wide) = (last(grid.len().min(rows)), last(grid.cols().min(cols)));
        let cursor = (screen.cursor.row.min(high), screen.cursor.col.min(wide));
        if style.is_some() || was.as_ref().map(|was| was.cursor) != Some(cursor) {
            let _ = write!(out, "\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1);
        }
        // (The rows shown as they were sent: those printed are as they are now.)
        let rows = match was {
            Some(was) => was.rows,
            None => grid.iter().take(rows).map(|row| Shot::of(row, links)).collect(),
        };
        sent.0 = Some(Sent { rows, height: grid.len(), size, cursor, look, modes });
        if out.len() == "\x1b[?2026h".len() {
            return Vec::new();
        }
        out.push_str("\x1b[?2026l");
        out.into_bytes()
    }
}

/// What a terminal was last sent of a `Term` by `Term::frame`, to tell it what changed since: none
/// (`Frame::default()`) for a terminal of which nothing is known.
#[derive(Clone, Default)]
pub struct Frame(Option<Sent>);

/// The rows shown, each with the targets of its links; how many rows the screen had, the terminal's size, the
/// cursor's place, whether it is shown and its shape, and the modes.
#[derive(Clone)]
struct Sent {
    rows: Vec<Shot>,
    height: usize,
    size: (usize, usize),
    cursor: (usize, usize),
    look: (bool, CursorShape),
    modes: Modes,
}

/// A row as it was sent, and the targets its links had then.
#[derive(Clone)]
struct Shot(Row, Vec<(u16, Box<str>)>);

impl Shot {
    fn of(row: &Row, links: &Links) -> Shot {
        let mut targets: Vec<(u16, Box<str>)> = Vec::new();
        for id in row.cells().iter().map(|cell| cell.link).filter(|id| *id != 0) {
            if let Some(uri) = links.get(id).filter(|_| targets.iter().all(|(kept, _)| *kept != id)) {
                targets.push((id, uri.into()));
            }
        }
        Shot(row.clone(), targets)
    }
}

/// Whether row `old`, as it was sent, shows as `row` does with `links`.
fn same(Shot(old, was): &Shot, row: &Row, links: &Links) -> bool {
    let target = |id: u16| was.iter().find(|(kept, _)| *kept == id).map(|(_, uri)| &**uri);
    let (cells, olds) = (row.cells(), old.cells());
    // (A cell of one character and no link is the same as an equal one, wherever its row keeps clusters.)
    row.len() == old.len()
        && (0..cells.len().max(olds.len())).all(|x| {
            let (cell, was) = (cells.get(x).unwrap_or(&Cell::DEFAULT), olds.get(x).unwrap_or(&Cell::DEFAULT));
            (cell == was && cell.link == 0 && !cell.is_cluster())
                || (row.cell(x) == old.cell(x) && links.get(cell.link) == target(was.link))
        })
}

/// How many of `cells` are up to the last but one that looks a blank of the default pen (drawn, protected or not).
fn used(cells: &[Cell]) -> usize {
    let blank = Cell::space(Style::default());
    cells
        .iter()
        .rposition(|c| (if c.is_gap() { Cell::space(c.style) } else { *c }).with_style(c.style.visual()) != blank)
        .map_or(0, |last| last + 1)
}

/// The pen's looks `to`, if `style` does not have them already.
fn pen(style: &mut Style, to: Style, out: &mut String) {
    let to = to.visual();
    if core::mem::replace(style, to) != to {
        to.sgr(out);
    }
}

/// Prints the cells of `row` before column `end`, from its first column, in their pens and links, the row's edge
/// (where a cluster drawn past it is told by its first character) at column `edge`: after a cell that is not one ASCII
/// character the next is put by its column (CHA), and U+200B keeps apart two characters that would read as one where
/// they are kept as one. Whether the last is not one ASCII character.
fn print(row: &Row, end: usize, edge: usize, style: &mut Style, links: &Links, out: &mut String) -> bool {
    let (mut odd, mut link, mut joiner) = (false, 0, Joiner::default());
    for (x, cell) in row.cells().iter().enumerate().take(end).filter(|(_, cell)| !cell.is_tail()) {
        if core::mem::take(&mut odd) {
            let _ = write!(out, "\x1b[{}G", x + 1);
        }
        if core::mem::replace(&mut link, cell.link) != cell.link {
            links.tell(link, out);
        }
        pen(style, cell.style, out);
        let text = told(row.str(cell), edge.saturating_sub(x));
        if joiner.apart(text) {
            out.push('\u{200b}');
        }
        out.push_str(text);
        odd = !(text.len() == 1 && text.is_ascii());
    }
    if link != 0 {
        links.tell(0, out);
    }
    odd
}

/// What is printed of a cluster with `room` columns left in its row: one of more than one character that a
/// terminal not joining it draws past the row's end (xterm and Alacritty draw a ZWJ sequence so) as its first
/// character, if that takes the cluster's columns, as the rest would wrap there (at the bottom, scrolling).
pub(crate) fn told(text: &str, room: usize) -> &str {
    match text.char_indices().nth(1) {
        Some((end, _)) if spread(text) > room => text.get(..end).filter(|first| width(first) == width(text)),
        _ => None,
    }
    .unwrap_or(text)
}
