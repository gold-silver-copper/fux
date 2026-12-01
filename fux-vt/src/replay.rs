//! A terminal's state told as the bytes that make another so (`Term::replay`).

use crate::grid::{Cell, Row};
use crate::width::{Joiner, spread, width};
use crate::{Cursor, Links, Style, Term, Which, with_next};
use std::fmt::Write as _;

/// What brings a terminal in any state to the one a replay goes on from, leaving what belongs to its user and
/// what fux-vt does not keep (scrollback, colours, keyboard flags, the tab stops past the edge, titles,
/// modifyOtherKeys, DECSCNM, the cursor's colour…) as they are: a sequence or string cut off ends (CAN, then ST
/// for a terminal that keeps CAN in a string), as does a link (OSC 8); what follows is shown at once, at the end
/// (synchronized output); the alternate screen is cleared, its keyboard flags on top set to none (kitty and foot
/// keep them for the next program there) and left (1049, which every terminal with that screen knows; Alacritty
/// not 47); the modes, scroll region, cursor's shape and character sets as a reset leaves them.
const PRELUDE: &str = "\x18\x1b\\\x1b]8;;\x1b\\\x1b[?2026h\x1b[?1049h\x1b[m\x1b[2J\x1b[=0;1u\x1b[?1049l\x1b[?6l\x1b[r\x1b[4l\
    \x1b[?7h\x1b[?25h\x1b[0 q\x1b(B\x1b)B\x0f\x1b[?1l\x1b>\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?1004l";

impl Term {
    /// The bytes that bring a terminal of this size, in whatever state, to this one's, as far as a terminal can be
    /// told it without taking what is its user's (none is reset whole: RIS takes its scrollback). In order:
    /// `PRELUDE`; the main screen and, if the alternate one is shown, the tab stops (kitty keeps a screen's own) and
    /// it (entered by 1049, so the main screen's saved cursor is the one 1049 brings back), each with its rows, its
    /// saved cursor (DECSC) and its keyboard flags (assigned to the entry on top of its stack, then those pushed
    /// aside pushed); each tab stop left of the right edge, set or cleared; the colours the program set (OSC 4, 10,
    /// 11); the title and the icon's name the program set, empty too; the scroll region; the cursor (origin mode,
    /// place, pen, character sets); the modes; synchronized output ended, but if the program has it on; the
    /// link (OSC 8) open, if one is, so that what is printed next is part of it. A cell's link is told around
    /// it, each ended at its row's end. A row the
    /// text wraps into is told by wrapping into it, a cursor that waits to wrap by printing its row's last character
    /// again, as a program does; after a cell that is not one ASCII character the next is put by its column (CHA),
    /// in case a terminal measures it otherwise, and a row the next does not go on from is erased past its last cell
    /// in the default pen (EL), so one a terminal draws wider leaves nothing past it; but inside a row the next
    /// cell's CHA cuts it, and where the next row is wrapped into, one measured otherwise moves it. So a terminal
    /// that draws a cluster wider (xterm and Alacritty draw a ZWJ sequence as its wide characters) is made to hold
    /// fux-vt's cells, not what a program's own output would leave there.
    ///
    /// Not told, as no sequence tells a terminal so: history and the shell's marks; the character printed last, which
    /// the next one may join or REP repeat; a sequence or a character half read; a screen's first row going on from the
    /// row before; a gap at a row's end but where the next row goes on with a wide character (how a terminal makes one)
    /// and no cursor waits to wrap (its character is printed again); a character whose parts are not one printed anew
    /// (one between them was dropped, having no room): it is told as printed anew. Not told, as they are the terminal's
    /// user's: the tab stops past the right edge (a resize may bring them in); colours the program did not set or set
    /// back (OSC 104, 110, 111 would take the user's); the keyboard flags pushed beneath those told (a program that
    /// pops more than it pushed reaches them: a holder that pushes an entry of its own first and counts those above it,
    /// as koh does, keeps them); a title or icon name the program never set; the titles put aside, as a terminal's
    /// stack cannot be emptied (a program's `CSI 23 t` may bring back one the terminal had); modes 2048 and 2031, as
    /// the reports a program asked for are its holder's to send; the outer colours told (`Term::tell_colours`), the
    /// terminal's own. With the main screen shown, the alternate one (xterm clears it as it leaves it and tmux drops
    /// it) with its saved cursor and keyboard flags (those on top are none). Told otherwise: a cursor in origin mode
    /// above the scroll region (only DECRC puts one there, and the saved cursor it would come from is wanted for its
    /// own) at the region's top; one below it (no move reaches it on every terminal) as the terminal's DECRC brings it
    /// back if the saved cursor is on its row (xterm: at the region's bottom), then moved by columns (Alacritty's CHA
    /// puts it into the region), else at the region's bottom; a saved one past the screen (a resize leaves the
    /// alternate screen's so) as DECRC brings it back; a cluster of more than one character that a terminal not joining
    /// it draws past its row's end, wrapping the rest (xterm and Alacritty a ZWJ sequence), as its first character if
    /// that takes its columns. What the holder tells the terminal (`Told`, `set_history_max`, `set_keep_rows`) it tells
    /// again.
    ///
    /// Seen on real terminals: Alacritty knows no `CSI = flags ; mode u`, so the flags a program pushed before stay
    /// in force. An underline but straight (curly, dotted…) is told as `4` then `4:n`, which a terminal without the
    /// colon form (xterm) shows straight. Kitty homes the cursor as it enters the alternate screen; fux-vt, and so a
    /// replay, follows xterm. tmux ends synchronized output after a 1049 switch, so there the redraw is not shown at
    /// once and a program's own comes back off. xterm's jump scroll may drop from its history the lines that
    /// scrolled just before the prelude's 1049 round trip. Copied off the screen, the text differs: tabs are told as
    /// moves, DEC line drawing as Unicode's, and blanks at a row's end dropped.
    pub fn replay(&self) -> Vec<u8> {
        let (mut out, shown, margins) = (String::from(PRELUDE), self.screen.which, self.margins());
        let (cursor, buffer) = (self.screen.cursor, self.screen.buffer());
        let (grid, full) = (&buffer.grid, (0, buffer.grid.len().saturating_sub(1)));
        let saved = at(grid, buffer.saved, full);
        let restore = cursor.origin && buffer.saved.origin && cursor.row > margins.1 && saved.0 == cursor.row;
        let live = (cursor, if restore { (margins.0, full.1) } else { margins });
        for which in [Some(Which::Main), (shown == Which::Alt).then_some(Which::Alt)].into_iter().flatten() {
            let buffer = if which == Which::Alt { &self.screen.alt } else { &self.screen.main };
            if which == Which::Alt {
                // (On the main screen too, where kitty keeps its own; its cursor as saved.)
                self.tab_stops(&mut out);
                out.push_str("\x1b8\x1b[?1049h");
            }
            let (grid, full) = (&buffer.grid, (0, buffer.grid.len().saturating_sub(1)));
            let waits = [Some((buffer.saved, full)), (which == shown).then_some(live)];
            let links = &self.screen.links;
            paint(grid, waits.map(|c| c.map(|(c, m)| at(grid, c, m)).filter(|at| at.2)), links, &mut out);
            place(grid, buffer.saved, full, None, links, &mut out);
            out.push_str("\x1b7");
            // (Never a bare `CSI u`, which a terminal that knows no flags may take for DECRC.)
            let (flags, kept) = &buffer.keys;
            for (i, flags) in kept.iter().chain([flags]).enumerate() {
                let _ = write!(out, "\x1b[{}u", if i == 0 { format!("={flags};1") } else { format!(">{flags}") });
            }
        }
        self.tab_stops(&mut out);
        for (slot, [r, g, b]) in &self.palette.0 {
            let _ = write!(out, "\x1b]{};#{r:02x}{g:02x}{b:02x}\x1b\\", slot.osc());
        }
        let same = self.icon == self.title;
        let names =
            [("1", &self.icon), ("2", &self.title)].into_iter().filter_map(|(n, name)| Some((n, name.as_ref()?)));
        for (n, name) in names.take(if same { 1 } else { 2 }) {
            let _ = write!(out, "\x1b]{};{name}\x1b\\", if same { "0" } else { n });
        }
        let _ = write!(out, "\x1b[{};{}r", margins.0 + 1, margins.1 + 1);
        place(grid, cursor, live.1, restore.then_some((saved.1, saved.2)), &self.screen.links, &mut out);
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
            (!screen.sync).then(|| "\x1b[?2026l".into()),
        ];
        switches.chain(more.into_iter().flatten()).for_each(|mode| out.push_str(&mode));
        if self.screen.links.active != 0 {
            self.screen.links.tell(self.screen.links.active, &mut out);
        }
        out.into_bytes()
    }

    /// Each tab stop left of the right edge, set or cleared.
    fn tab_stops(&self, out: &mut String) {
        for col in 0..self.screen.cols() {
            let set = self.tabs.get(col) == Some(&true);
            let _ = write!(out, "\x1b[{}G{}", col + 1, if set { "\x1bH" } else { "\x1b[g" });
        }
    }
}

/// The rows of a screen, cleared first, each from its first column: a row that the next goes on from is
/// written to its end, and the next is wrapped into (a wide character that had no room in the last cell
/// leaves its gap there, but on the row where a cursor `waits`, which writes it over); another ends where its
/// blanks do. After a cell that is not one ASCII character the next is put by its column, but where it is
/// wrapped into, and after the last of a row that ends so the rest is erased. U+200B keeps apart two characters
/// that would read as one where they are kept as one.
fn paint(grid: &[Row], waits: [Option<(usize, usize, bool)>; 2], links: &Links, out: &mut String) {
    out.push_str("\x1b[m\x1b[2J\x0f\x1b(B");
    let (mut style, mut link, mut joiner) = (Style::default(), 0, Joiner::default());
    // (A link is told apart from the looks.)
    let mut pen = |out: &mut String, to: Style| {
        let to = Style { link: 0, ..to };
        (std::mem::replace(&mut style, to) != to).then(|| to.sgr(out))
    };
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
        // (Wrapped into, a row has a character at least. `odd`: the cell before is not one ASCII character.)
        let (mut odd, end) = (false, used.max(usize::from(wrapped)));
        let cells = cells.iter().enumerate().take(end);
        for (x, cell) in cells.filter(|(_, cell)| !cell.is_tail()) {
            if std::mem::take(&mut odd) {
                let _ = write!(out, "\x1b[{}G", x + 1);
            }
            if std::mem::replace(&mut link, cell.style.link) != cell.style.link {
                links.tell(link, out);
            }
            pen(out, cell.style);
            let text = told(row.str(cell), row.cells().len().saturating_sub(x));
            let mut chars = text.chars();
            if chars.next().is_some_and(|first| joiner.joins(first)) {
                (joiner, chars) = (Joiner::default(), text.chars());
                out.push('\u{200b}');
            }
            chars.for_each(|c| _ = joiner.joins(c));
            out.push_str(text);
            odd = !(text.len() == 1 && text.is_ascii());
        }
        if std::mem::take(&mut link) != 0 {
            links.tell(0, out);
        }
        if odd && !goes_on && end < row.cells().len() {
            pen(out, Style::default());
            let _ = write!(out, "\x1b[{}G\x1b[K", end + 1);
        }
        if let Some(last) = row.cells().last().filter(|_| gap) {
            pen(out, last.style);
            let _ = write!(out, "\x1b[{}G\x1b[X", row.cells().len());
        }
    }
}

/// Puts the cursor as `cursor` is, the scroll region being `top` to `bottom`: origin mode first (it moves the
/// cursor home) and its place, or, to `restore` it, the saved cursor brought back (DECRC; `restore` holds the
/// column it comes back to and whether it waits to wrap there) and moved by columns; its wait to wrap; its
/// pen, its character sets and shift.
fn place(
    grid: &[Row],
    cursor: Cursor,
    (top, bottom): (usize, usize),
    restore: Option<(usize, bool)>,
    links: &Links,
    out: &mut String,
) {
    let (row, col, waits) = at(grid, cursor, (top, bottom));
    if let Some((from, waited)) = restore {
        // (CUF and CUB, as Alacritty's CHA would put the cursor into the region; a wait ended by a step back.)
        out.push_str("\x1b8");
        match from.cmp(&col) {
            std::cmp::Ordering::Less => _ = write!(out, "\x1b[{}C", col - from),
            std::cmp::Ordering::Greater => _ = write!(out, "\x1b[{}D", from - col),
            std::cmp::Ordering::Equal => out.push_str(if waited { "\x1b[D\x1b[C" } else { "" }),
        }
    } else {
        let (on, at) = if cursor.origin { ('h', row.saturating_sub(top)) } else { ('l', row) };
        let _ = write!(out, "\x1b[?6{on}\x1b[{};{}H", at + 1, col + 1);
    }
    if let Some(cells) = grid.get(row).filter(|_| waits) {
        let tail = cells.cells().get(col).is_some_and(Cell::is_tail);
        let x = col.saturating_sub(usize::from(tail));
        if let Some(cell) = cells.cells().get(x) {
            // (U+200B if the character before would take it into its own, as in `paint`.)
            let mut joiner = Joiner::default();
            let before = cells.cells().iter().take(x).rev().find(|cell| !cell.is_tail());
            before.map(|cell| cells.str(cell)).unwrap_or_default().chars().for_each(|c| _ = joiner.joins(c));
            let joins = cells.str(cell).chars().next().is_some_and(|c| joiner.joins(c));
            out.push_str(if tail { "\x08" } else { "" });
            cell.style.sgr(out);
            let link = cell.style.link;
            (link != 0).then(|| links.tell(link, out));
            let text = told(cells.str(cell), cells.cells().len().saturating_sub(x));
            let _ = write!(out, "\x0f\x1b(B{}{text}", if joins { "\u{200b}" } else { "" });
            (link != 0).then(|| links.tell(0, out));
        }
    }
    cursor.style.sgr(out);
    let ([g0, g1], set) = (cursor.graphics.map(|graphics| if graphics { '0' } else { 'B' }), cursor.shift);
    let _ = write!(out, "\x1b({g0}\x1b){g1}{}", if set { '\x0e' } else { '\x0f' });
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

/// Where `cursor` is put on `grid`, the scroll region being `top` to `bottom`, and whether it waits to wrap
/// there: past the edge, at the edge, as DECRC brings it back; in origin mode outside the region, at its edge.
fn at(grid: &[Row], cursor: Cursor, (top, bottom): (usize, usize)) -> (usize, usize, bool) {
    let (rows, cols) = (grid.len(), grid.first().map_or(1, |row| row.cells().len()));
    let (low, high) = if cursor.origin { (top, bottom) } else { (0, rows) };
    let row = cursor.row.max(low).min(high).min(rows.saturating_sub(1));
    (row, cursor.col.min(cols.saturating_sub(1)), cursor.wrap && cursor.col + 1 == cols)
}
