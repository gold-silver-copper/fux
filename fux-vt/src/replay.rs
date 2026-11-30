//! A terminal's state told as the bytes that make another so (`Term::replay`).

use crate::grid::{Cell, Row};
use crate::width::Joiner;
use crate::{Cursor, Style, Term, Which, with_next};
use std::fmt::Write as _;

impl Term {
    /// The bytes that bring a terminal of this size, just reset (RIS), to this one's state, as far
    /// as a terminal can be told it. In order: each screen, the one not shown first (entered and
    /// left as mode 1049 does, so the main screen's saved cursor is the one 1049 brings back), with
    /// its rows, its saved cursor (DECSC) and its keyboard flags with those pushed aside; the tab
    /// stops; the colours the program set (OSC 4, 10, 11); the titles put aside and the title; the
    /// scroll region; the cursor (origin mode, place, pen, character sets); the modes, synchronized
    /// output last. A row the text wraps into is told by wrapping into it, a cursor that waits to
    /// wrap by printing its row's last character again, as a program does.
    ///
    /// Not told, as no sequence tells a terminal so: history and the shell's marks; the character printed last,
    /// which the next one may join or REP repeat; a sequence or a character half read; the main screen's first row
    /// going on from history's last line; a gap at a row's end but where the next row goes on with a wide character
    /// (how a terminal makes one) and no cursor waits to wrap (its character is printed again); the tab stops past
    /// the right edge; a character whose parts are not one printed anew (one between them was dropped, having no
    /// room): they are told as printed anew. A cursor in origin mode above the scroll region (only DECRC puts one
    /// there, and the saved cursor it would come from is wanted for its own) is told at the region's top; a saved
    /// one past the screen (a resize leaves the alternate screen's so) as DECRC brings it back. What the holder
    /// tells the terminal (`Told`, `set_history_max`, `set_keep_rows`) it tells again.
    pub fn replay(&self) -> Vec<u8> {
        let (mut out, shown, margins) = (String::new(), self.screen.which, self.margins());
        let order = if shown == Which::Alt { [Which::Main, Which::Alt] } else { [Which::Alt, Which::Main] };
        for (i, which) in order.into_iter().enumerate() {
            let buffer = if which == Which::Alt { &self.screen.alt } else { &self.screen.main };
            let switch = if which == Which::Alt { "\x1b[?1049h" } else { "\x1b[?1049l" };
            out.push_str(if which == Which::Alt || i > 0 { switch } else { "" });
            let (grid, full) = (&buffer.grid, (0, buffer.grid.len().saturating_sub(1)));
            let live = (which == shown).then_some((self.screen.cursor, margins));
            let waits = [Some((buffer.saved, full)), live].map(|c| c.map(|(c, m)| at(grid, c, m)).filter(|at| at.2));
            paint(grid, waits, &mut out);
            place(grid, buffer.saved, full, &mut out);
            out.push_str("\x1b7");
            // (No keyboard flags if none were asked for: a terminal that knows none may take `CSI u` for DECRC.)
            let (flags, kept) = &buffer.keys;
            for (i, flags) in kept.iter().chain([flags]).filter(|_| *flags != 0 || !kept.is_empty()).enumerate() {
                let _ = write!(out, "\x1b[{}{flags}u", if i == 0 { '=' } else { '>' });
            }
        }
        // (The tab stops that are not where a reset puts them.)
        let tabs = self.tabs.iter().enumerate().take(self.screen.cols());
        for (col, stop) in tabs.filter(|(col, stop)| **stop != col.is_multiple_of(8)) {
            let _ = write!(out, "\x1b[{}G{}", col + 1, if *stop { "\x1bH" } else { "\x1b[g" });
        }
        for (slot, [r, g, b]) in &self.palette.0 {
            let _ = write!(out, "\x1b]{};#{r:02x}{g:02x}{b:02x}\x1b\\", slot.osc());
        }
        self.titles.iter().for_each(|title| _ = write!(out, "\x1b]2;{title}\x1b\\\x1b[22t"));
        let _ = write!(out, "\x1b]2;{}\x1b\\\x1b[{};{}r", self.title, margins.0 + 1, margins.1 + 1);
        place(&self.screen.buffer().grid, self.screen.cursor, margins, &mut out);
        // The modes that are not as a reset leaves them (the keypad's as most terminals know it).
        let (screen, mut modes) = (&self.screen, self.screen.modes);
        let switches = modes.switches().into_iter().filter(|switch| *switch.2);
        let switches = switches.map(|(mode, ..)| if mode == 66 { "\x1b=".into() } else { format!("\x1b[?{mode}h") });
        let shape = screen.cursor_shape.number();
        let more = [
            screen.modes.mouse.number().map(|mouse| format!("\x1b[?{mouse}h")),
            self.insert.then(|| "\x1b[4h".into()),
            (!screen.autowrap).then(|| "\x1b[?7l".into()),
            (!screen.cursor_shown).then(|| "\x1b[?25l".into()),
            (shape != 0).then(|| format!("\x1b[{shape} q")),
            screen.sync.then(|| "\x1b[?2026h".into()),
        ];
        switches.chain(more.into_iter().flatten()).for_each(|mode| out.push_str(&mode));
        out.into_bytes()
    }
}

/// The rows of a screen, each from its first column: a row that the next goes on from is
/// written to its end, and the next is wrapped into (a wide character that had no room in the
/// last cell leaves its gap there, but on the row where a cursor `waits`, which writes it over);
/// another ends where its blanks do. U+200B keeps apart two characters that would read as one.
fn paint(grid: &[Row], waits: [Option<(usize, usize, bool)>; 2], out: &mut String) {
    out.push_str("\x1b[m\x0f\x1b(B");
    let (mut style, mut joiner) = (Style::default(), Joiner::default());
    let mut pen = |out: &mut String, to: Style| (std::mem::replace(&mut style, to) != to).then(|| to.sgr(out));
    for (y, (row, goes_on)) in with_next(grid).enumerate() {
        let wrapped = y > 0 && row.continues();
        if !wrapped {
            let _ = write!(out, "\x1b[{};1H", y + 1);
            joiner = Joiner::default();
        }
        let wide = grid.get(y + 1).and_then(|next| next.cells().first()).is_some_and(Cell::is_wide);
        let (cells, gap) = (row.cells(), goes_on && wide && row.gap() && !waits.iter().flatten().any(|at| at.0 == y));
        let used = match goes_on {
            true => cells.len().saturating_sub(usize::from(gap)),
            false => cells.iter().rposition(|cell| *cell != Cell::blank(Style::default())).map_or(0, |last| last + 1),
        };
        // (Wrapped into, a row has a character at least.)
        for cell in cells.iter().take(used.max(usize::from(wrapped))).filter(|cell| !cell.is_tail()) {
            pen(out, cell.style);
            let text = row.str(cell);
            let mut chars = text.chars();
            if chars.next().is_some_and(|first| joiner.joins(first)) {
                (joiner, chars) = (Joiner::default(), text.chars());
                out.push('\u{200b}');
            }
            chars.for_each(|c| _ = joiner.joins(c));
            out.push_str(text);
        }
        if let Some(last) = cells.last().filter(|_| gap) {
            pen(out, last.style);
            out.push_str("\x1b[X");
        }
    }
}

/// Puts the cursor as `cursor` is, the scroll region being `top` to `bottom`: origin mode first (it
/// moves the cursor home), its place, its wait to wrap, its pen, its character sets and shift.
fn place(grid: &[Row], cursor: Cursor, (top, bottom): (usize, usize), out: &mut String) {
    let (row, col, waits) = at(grid, cursor, (top, bottom));
    let (on, down) = (if cursor.origin { 'h' } else { 'l' }, row.saturating_sub(bottom));
    let at = if cursor.origin { row.saturating_sub(top).min(bottom.saturating_sub(top)) } else { row };
    let _ = write!(out, "\x1b[?6{on}\x1b[{};{}H", at + 1, col + 1);
    if cursor.origin && down > 0 {
        let _ = write!(out, "\x1b[{down}e");
    }
    if let Some(cells) = grid.get(row).filter(|_| waits) {
        let tail = cells.cells().get(col).is_some_and(Cell::is_tail);
        if let Some(cell) = cells.cells().get(col.saturating_sub(usize::from(tail))) {
            out.push_str(if tail { "\x08" } else { "" });
            cell.style.sgr(out);
            let _ = write!(out, "\x0f\x1b(B\u{200b}{}", cells.str(cell));
        }
    }
    cursor.style.sgr(out);
    let ([g0, g1], set) = (cursor.graphics.map(|graphics| if graphics { '0' } else { 'B' }), cursor.shift);
    let _ = write!(out, "\x1b({g0}\x1b){g1}{}", if set { '\x0e' } else { '\x0f' });
}

/// Where `cursor` is put on `grid`, the scroll region starting at `top`, and whether it waits to wrap
/// there: past the edge, at the edge, as DECRC brings it back; in origin mode above the region, at its top.
fn at(grid: &[Row], cursor: Cursor, (top, _): (usize, usize)) -> (usize, usize, bool) {
    let (rows, cols) = (grid.len(), grid.first().map_or(1, |row| row.cells().len()));
    let row = cursor.row.max(top * usize::from(cursor.origin)).min(rows.saturating_sub(1));
    (row, cursor.col.min(cols.saturating_sub(1)), cursor.wrap && cursor.col + 1 == cols)
}
