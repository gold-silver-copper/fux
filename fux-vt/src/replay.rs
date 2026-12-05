//! A terminal's state told as the bytes that make another so (`Term::replay`).

use crate::grid::{Cell, Row};
use crate::width::{Joiner, spread, width};
use crate::{Cursor, CursorShape, Guard, Links, Modes, MouseMode, PROTECTED, Style, Term, Which, with_next};
use std::fmt::Write as _;

/// What brings a terminal in any state to the one a replay goes on from, leaving what belongs to its user and
/// what fux-vt does not keep (scrollback, colours, keyboard flags, the tab stops past the edge, titles,
/// modifyOtherKeys, DECSCNM, the cursor's colour…) as they are: a sequence or string cut off ends (CAN, then ST
/// for a terminal that keeps CAN in a string), as does a link (OSC 8); the protection is DEC's, so that an erase
/// takes what is protected (DECSCA); what follows is shown at once, at the end
/// (synchronized output); the alternate screen is cleared, its keyboard flags on top set to none (kitty and foot
/// keep them for the next program there) and left (1049, which every terminal with that screen knows; Alacritty
/// not 47); the modes, scroll region, DECSACE, cursor's shape and character sets as a reset leaves them.
const PRELUDE_HEAD: &str = "\x18\x1b\\\x1b]8;;\x1b\\\x1b[0\"q\x1b[?2026h\x1b[?1049h\x1b[m\x1b[2J\x1b[=0;1u\x1b[?1049l";
const PRELUDE_TAIL: &str = "\x1b[?6l\x1b[?69l\x1b[r\x1b[4l\x1b[*x\
    \x1b[?7h\x1b[?25h\x1b[0 q\x1b(B\x1b)B\x0f\x1b[?1l\x1b>\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?1004l";

impl Term {
    /// The bytes that bring a terminal of this size, in whatever state, to this one's, as far as a terminal can be told
    /// it without taking what is its user's (none is reset whole: RIS takes its scrollback). In order: `PRELUDE`; the
    /// main screen and, if the alternate one is shown, the tab stops (kitty keeps a screen's own) and it (entered by
    /// 1049, so the main screen's saved cursor is the one 1049 brings back), each with its rows, its saved cursor
    /// (DECSC) and its keyboard flags (assigned to the entry on top of its stack, then those pushed aside pushed); each
    /// tab stop left of the right edge, set or cleared; the colours the program set (OSC 4, 10, 11); the title and the
    /// icon's name the program set, empty too; the scroll region; the cursor (origin mode, place, pen and its
    /// protection, DEC's or ISO's, character sets); DECSACE; the modes; synchronized output ended, but if the program
    /// has it on; the link (OSC 8) open, if one is, so that what is printed next is part of it. A cell's link is told
    /// around it, each ended at its row's end, and its protection before it; one never drawn (`Cell::is_drawn`) is
    /// erased (EL), not printed. With no protection asked for (`Guard`) and something told protected, that is told as a
    /// program comes to it, by DECSCA and an erase of a whole screen that keeps nothing: with the main screen shown, of
    /// the alternate one, at the end; else of the main screen, if all printed there is protected or made without the
    /// pen, or of the alternate one as it is entered: painted in the pen's protection, a blank with none then erased
    /// (ECH, ICH; its looks DECCARA's), an E with none left by DECALN, any other with none printed again after EPA; but
    /// by a reset (DECSTR) at the end, which keeps the cursor, if all else it takes is as it leaves it but the pen's
    /// looks, character sets and DECLRMM. A row the text wraps into is told by wrapping into it, a cursor that waits to
    /// wrap by DECRC if its saved cursor waits there, else by printing its row's last character again (after such an
    /// erase, in the pen's protection, of the alternate screen or the main one, mode 47; else a cell copied back over
    /// it, DECCRA, or its region scrolled down onto it, SD); after a cell that is not one ASCII character the next is
    /// put by its column (CHA), in case a terminal measures it otherwise, and a row the next does not go on from is
    /// erased past its last cell in the default pen (EL), so one a terminal draws wider leaves nothing past it; but
    /// inside a row the next cell's CHA cuts it, and where the next row is wrapped into, one measured otherwise moves
    /// it. So a terminal that draws a cluster wider (xterm and Alacritty draw a ZWJ sequence as its wide characters) is
    /// made to hold fux-vt's cells, not what a program's own output would leave there.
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
    /// it) with its saved cursor and keyboard flags (those on top are none); a cell never drawn that a wrap or wait
    /// needs printed; after EPA on a screen so painted, the protection of the pen or the cell it waits on, unless a
    /// saved cursor's pen has one to bring back (DECRC: DECSCA and SPA ask for protection). Told otherwise: a cursor in
    /// origin mode above the scroll region (only DECRC puts one there, and the saved cursor it would come from is
    /// wanted for its own) at the region's top; one below it (no move reaches it on every terminal) as the terminal's
    /// DECRC brings it back if the saved cursor is on its row (xterm: at the region's bottom), then moved by columns
    /// (Alacritty's CHA puts it into the region), else at the region's bottom; a saved one past the screen (a resize
    /// leaves the alternate screen's so) as DECRC brings it back; a cluster of more than one character that a terminal
    /// not joining it draws past its row's end, wrapping the rest (xterm and Alacritty a ZWJ sequence), as its first
    /// character if that takes its columns. What the holder tells the terminal (`Told`, `set_history_max`,
    /// `set_keep_rows`) it tells again.
    ///
    /// Seen on real terminals: Alacritty knows no `CSI = flags ; mode u`, so the flags a program pushed before stay
    /// in force. An underline but straight (curly, dotted…) is told as `4` then `4:n`, which a terminal without the
    /// colon form (xterm) shows straight. Kitty homes the cursor as it enters the alternate screen; fux-vt, and so a
    /// replay, follows xterm. tmux ends synchronized output after a 1049 switch, so there the redraw is not shown at
    /// once and a program's own comes back off. xterm's jump scroll may drop from its history the lines that
    /// scrolled just before the prelude's 1049 round trip. Copied off the screen, the text differs: tabs are told as
    /// moves, DEC line drawing as Unicode's, and blanks at a row's end dropped.
    pub fn replay(&self) -> Vec<u8> {
        let mut out = String::from(PRELUDE_HEAD);
        out.push_str(if self.level4 { "\x1b[64;1\"p" } else { "\x1b[63;1\"p" });
        out.push_str(PRELUDE_TAIL);
        if self.extent != 0 {
            let _ = write!(out, "\x1b[{}*x", self.extent);
        }
        let (shown, margins, h_margins) = (self.screen.which, self.margins(), self.h_margins());
        let (cursor, buffer) = (self.screen.cursor, self.screen.buffer());
        let (grid, full) = (&buffer.grid, (0, buffer.grid.len().saturating_sub(1)));
        let (cols, full_cols) = (grid.cols(), (0, grid.cols().saturating_sub(1)));
        let saved_waits = buffer.saved.wrap
            && buffer.saved.col < cols
            && (buffer.saved.col + 1 == cols || (self.level4 && buffer.saved.col > 0));
        let saved = (buffer.saved.row.min(full.1), buffer.saved.col.min(full_cols.1), saved_waits);
        let (raw_row, raw_col) = (cursor.row.min(full.1), cursor.col.min(full_cols.1));
        let can_reach = !(saved.1 < raw_col && saved.1 <= h_margins.1 && raw_col > h_margins.1)
            && !(saved.1 > raw_col && saved.1 >= h_margins.0 && raw_col < h_margins.0);
        let outside_h = !(h_margins.0..=h_margins.1).contains(&raw_col);
        let edge = if raw_col <= h_margins.1 { h_margins.1 + 1 } else { cols };
        let off_edge = self.level4 && cursor.wrap && cursor.col < cols && raw_col > 0 && raw_col + 1 != edge;
        let need_v = cursor.origin && buffer.saved.origin && raw_row > margins.1 && saved.0 == raw_row;
        let need_h = cursor.origin
            && buffer.saved.origin
            && raw_row >= margins.0
            && outside_h
            && saved.0 == raw_row
            && can_reach;
        let need_wrap = self.has_lr()
            && off_edge
            && (!cursor.origin || raw_row >= margins.0)
            && cursor.origin == buffer.saved.origin
            && saved == (raw_row, raw_col, true);
        let restore = need_v || need_h || need_wrap;
        let reach = (need_v && can_reach) || need_h || need_wrap;
        let temp_lr = off_edge && !self.has_lr();
        let live_at = at(
            grid,
            cursor,
            if restore { (margins.0, full.1) } else { margins },
            if reach { full_cols } else { h_margins },
            if temp_lr { raw_col } else { h_margins.1 },
            need_wrap,
        );
        // (Anything told protected, while no protection is asked for: `Guard`.)
        let protected = |grid: &[Row]| grid.iter().flat_map(Row::cells).any(Cell::is_protected);
        let told = [Some(&self.screen.main), (shown == Which::Alt).then_some(&self.screen.alt)].into_iter().flatten();
        let off = self.guard == Guard::Off
            && (cursor.style.protects() || told.into_iter().any(|b| b.saved.style.protects() || protected(&b.grid)));
        let bare = || unguarded(&self.screen.main.grid, None, self.level4).all(|(.., made)| made.is_some());
        let reset = off && shown == Which::Alt && !cursor.style.protects() && !cursor.origin && margins == full;
        let as_told = Cursor { row: saved.0, col: saved.1, wrap: saved.2, ..buffer.saved };
        let reset = reset && !self.has_lr() && as_told == Cursor::default();
        let host = (off && shown == Which::Alt && !reset).then(|| if bare() { Which::Main } else { Which::Alt });
        // (DECRC brings the saved pen's protection back, which no DECSCA may set again on a host's way.)
        let from_saved = live_at == (cursor.row, cursor.col, true)
            && saved == live_at
            && buffer.saved.origin == cursor.origin
            && (host.is_none() || buffer.saved.style.protects() == cursor.style.protects());
        let under = grid.get(live_at.0).and_then(|row| row.cells().get(live_at.1));
        let again = !under.is_some_and(Cell::is_wide) && !from_saved;
        let needs = cursor.style.protects() || under.is_some_and(|cell| live_at.2 && again && cell.is_protected());
        // (On a host's way, a wait in a scroll region whose top row is blank as a scroll down (SD) leaves one: the region
        // painted a row higher, the next row's character printed again at the wait, in the pen's protection.)
        let printing = host.is_some() && live_at.2 && again && !restore;
        let (main, (top, bottom)) = (&self.screen.main.grid[..], margins);
        let (on_main, on_alt) = (redrawn(main, live_at), redrawn(grid, live_at));
        let exact = |cell: Option<&Cell>| cell.is_some_and(|cell| cell.is_protected() == cursor.style.protects());
        let blank_top = |rows: &[Row]| {
            let row = rows.get(top).filter(|row| !row.continues() && !rows.get(top + 1).is_some_and(Row::continues))?;
            let blank = Cell::blank(row.cells().first()?.style);
            let shown = |x, c: &Cell| {
                (top, x) == (live_at.0, live_at.1) && std::ptr::eq(rows, &grid[..]) && c.drawn() == blank.drawn()
            };
            let next = redrawn(rows, (live_at.0 + 1, live_at.1, true)).filter(|cell| cell.is_drawn());
            let blank = row.cells().iter().enumerate().all(|(x, c)| *c == blank || shown(x, c)).then_some(blank);
            blank.filter(|_| (live_at.0 == bottom || exact(next)) && !rows.get(bottom + 1).is_some_and(Row::continues))
        };
        let scrolls = printing && (top..=bottom).contains(&live_at.0) && !self.has_lr() && !temp_lr;
        let scrolls = scrolls && !exact(on_alt) && !exact(on_main.filter(|cell| cell.is_drawn()));
        let scroll = [(Which::Alt, &grid[..]), (Which::Main, main)].into_iter().filter(|_| scrolls);
        let scroll = scroll.filter_map(|(which, rows)| Some((which, rows, blank_top(rows)?))).next();
        let mut shifted = scroll.map(|(_, rows, _)| rows.to_vec()).unwrap_or_default();
        if let Some(region) = shifted.get_mut(top..=bottom) {
            region.rotate_left(1);
        }
        let painted = |which| if scroll.is_some_and(|scroll| scroll.0 == which) { &shifted[..] } else { &grid[..] };
        let (alt_rows, main_rows) =
            (painted(Which::Alt), if scroll.is_some_and(|s| s.0 == Which::Main) { &shifted[..] } else { main });
        let (links, fix) = (&self.screen.links, |rows: &[Row], wait, (front, back), out: &mut String| {
            let pen = needs || protected(rows);
            let _ = write!(out, "{front}\x1b[{}\"q\x1b[?2J", u8::from(pen));
            let lost = paint(rows, wait, &self.screen.links, Some((pen, self.level4)), out) && needs;
            let from = [(&self.screen.alt, "\x1b8"), (&self.screen.main, "\x1b[?47l\x1b8\x1b[?47h")];
            let from = from.into_iter().find(|(buffer, _)| lost && buffer.saved.style.protects());
            let _ = write!(out, "{back}{}", from.map_or(if needs { "" } else { "\x1bW" }, |(_, how)| how));
            needs && (!lost || from.is_some())
        });
        // (Whether a host left the pen protected.)
        let mut pen_kept = false;
        for which in [Some(Which::Main), (shown == Which::Alt).then_some(Which::Alt)].into_iter().flatten() {
            let buffer = if which == Which::Alt { &self.screen.alt } else { &self.screen.main };
            if which == Which::Alt {
                // (On the main screen too, where kitty keeps its own; its cursor as saved.)
                self.tab_stops(&mut out);
                out.push_str("\x1b8\x1b[?1049h");
                if self.screen.main.saved.style.protects() {
                    out.push_str("\x1b[0\"q");
                }
            }
            let grid = if which == Which::Alt { alt_rows } else { main_rows };
            save_cursor(buffer.saved, (grid.len(), buffer.grid.cols()), self.level4, &mut out);
            let wait = (which == shown && live_at.2).then_some((live_at.0, live_at.1, again));
            let here = which == Which::Alt && host == Some(which);
            pen_kept |=
                if here { fix(grid, wait, ("", ""), &mut out) } else { paint(grid, wait, links, None, &mut out) };
            // (Never a bare `CSI u`, which a terminal that knows no flags may take for DECRC.)
            let (flags, kept) = &buffer.keys;
            for (i, flags) in kept.iter().chain([flags]).enumerate() {
                let _ = if i == 0 { write!(out, "\x1b[={flags};1u") } else { write!(out, "\x1b[>{flags}u") };
            }
        }
        pen_kept |= host == Some(Which::Main) && fix(main_rows, None, ("\x1b[?47l\x1b[2J", "\x1b[?47h"), &mut out);
        self.tab_stops(&mut out);
        for (slot, [r, g, b]) in &self.palette.0 {
            let _ = write!(out, "\x1b]{slot};#{r:02x}{g:02x}{b:02x}\x1b\\");
        }
        let same = self.icon == self.title;
        let names =
            [("1", &self.icon), ("2", &self.title)].into_iter().filter_map(|(n, name)| Some((n, name.as_ref()?)));
        for (n, name) in names.take(if same { 1 } else { 2 }) {
            let _ = write!(out, "\x1b]{};{name}\x1b\\", if same { "0" } else { n });
        }
        let _ = write!(out, "\x1b[{};{}r", margins.0 + 1, margins.1 + 1);
        let place_h = if temp_lr {
            let _ = write!(out, "\x1b[?69h\x1b[1;{}s", raw_col + 1);
            (0, raw_col)
        } else {
            if self.screen.declrmm {
                out.push_str("\x1b[?69h");
                if self.has_lr() {
                    let _ = write!(out, "\x1b[{};{}s", h_margins.0 + 1, h_margins.1 + 1);
                }
            }
            h_margins
        };
        // (On a host's way a wait's character is printed again in the pen's protection: the alternate screen's, or
        // else the main one's if drawn, through mode 47, whichever's the pen may have then and keep or leave; else, at
        // level 4, either, a cell as it is copied back over it (DECCRA), which keeps the wait.)
        let may = |cell: Option<&Cell>| {
            cell.is_some_and(|cell| if cell.is_protected() { pen_kept } else { !cursor.style.protects() })
        };
        let copies = printing && (pen_kept || !cursor.style.protects()) && self.level4;
        // (In origin mode, of a cell in the margins, told from their corner.)
        let (dy, dx) = if cursor.origin { (top, place_h.0) } else { (0, 0) };
        let inside = |y: usize, x: usize| !cursor.origin || ((top..=bottom).contains(&y) && x >= dx && x <= place_h.1);
        let source = |grid: &[Row], shown: bool| {
            // (DECCRA's copy is drawn, as xterm's: on the main screen, of a drawn cell only.)
            let at = grid.get(live_at.0)?.cells().get(live_at.1).filter(|c| !c.is_tail() && !c.is_wide())?;
            let at = Some(at).filter(|at| shown || at.is_drawn())?;
            let same = |c: &Cell| if shown { c.drawn() == at.drawn() } else { c == at };
            let cells =
                grid.iter().enumerate().flat_map(|(y, row)| row.cells().iter().enumerate().map(move |c| (y, c)));
            let from =
                |&(y, (x, c)): &(usize, (usize, &Cell))| (y, x) != (live_at.0, live_at.1) && inside(y, x) && same(c);
            cells.filter(|_| copies).find(from).map(|(y, (x, _))| (y - dy, x - dx))
        };
        let (by_main, copy) = match () {
            _ if scroll.is_some() => (scroll.is_some_and(|scroll| scroll.0 == Which::Main), None),
            _ if !printing || may(on_alt) => (false, None),
            _ if may(on_main.filter(|cell| cell.is_drawn())) => (true, None),
            _ => source(grid, true)
                .map(|at| (false, Some(at)))
                .or(source(main, false).map(|at| (true, Some(at))))
                .unwrap_or_default(),
        };
        let on = redrawn(if by_main { main_rows } else { alt_rows }, live_at);
        let unguarded = printing && copy.is_none() && may(on) && !on.is_some_and(Cell::is_protected);
        let _ = write!(out, "{}{}", if unguarded { "\x1bW" } else { "" }, if by_main { "\x1b[?47l" } else { "" });
        place(
            if by_main { main_rows } else { alt_rows },
            cursor,
            live_at,
            (margins.0, place_h),
            (restore || from_saved).then_some((saved.1, saved.2, from_saved)),
            (links, host.is_none()),
            &mut out,
        );
        if let Some((y, x)) = copy {
            let to = (live_at.0 - dy + 1, live_at.1 - dx + 1);
            let _ = write!(out, "\x1b[{};{};{0};{1};1;{};{};1$v", y + 1, x + 1, to.0, to.1);
        }
        if let Some((.., blank)) = scroll {
            blank.style.sgr(&mut out);
            out.push_str(if self.screen.declrmm { "\x1b[?69l\x1b[T\x1b[?69h" } else { "\x1b[T" });
        }
        out.push_str(if by_main { "\x1b[?47h" } else { "" });
        out.push_str(if reset { "\x1b[!p" } else { "" });
        cursor.style.sgr(&mut out);
        let ([g0, g1], set) = (cursor.graphics.map(|graphics| if graphics { '0' } else { 'B' }), cursor.shift);
        let _ = write!(out, "\x1b({g0}\x1b){g1}{}", if set { '\x0e' } else { '\x0f' });
        // The pen's protection, and whose it is: ISO's (SPA, then EPA if the pen has none), DEC's or none.
        let protected = cursor.style.protects();
        let _ = match self.guard {
            Guard::Iso => write!(out, "\x1bV{}", if protected { "" } else { "\x1bW" }),
            Guard::Off if !off => Ok(()),
            Guard::Off if shown == Which::Alt => out.write_str(if protected { "" } else { "\x1bW" }),
            _ => write!(out, "\x1b[{}\"q", u8::from(protected)),
        };
        if temp_lr || reset {
            out.push_str("\x1b[?69l");
            if self.screen.declrmm {
                out.push_str("\x1b[?69h");
            }
        }
        // (None asked for, the main screen shown: as the source may have come to it, by an erase that keeps nothing,
        // of the alternate screen (not told), the cursor saved there and brought back.)
        if off && shown == Which::Main {
            out.push_str("\x1b[?47h\x1b7\x1b[2J\x1b[?2J\x1b8\x1b[?47l");
        }
        // The modes that are not as a reset leaves them (the keypad's as most terminals know it).
        let (screen, mut modes) = (&self.screen, self.screen.modes);
        for (mode, ..) in modes.switches().into_iter().filter(|switch| *switch.2) {
            let _ = if mode == 66 { out.write_str("\x1b=") } else { write!(out, "\x1b[?{mode}h") };
        }
        let _ = screen.modes.mouse.number().map(|mouse| write!(out, "\x1b[?{mouse}h"));
        let more = [(self.insert, "\x1b[4h"), (!screen.autowrap, "\x1b[?7l"), (!screen.cursor_shown, "\x1b[?25l")];
        more.into_iter().filter(|more| more.0).for_each(|(_, more)| out.push_str(more));
        let shape = screen.cursor_shape.number();
        let _ = (shape != 0).then(|| write!(out, "\x1b[{shape} q"));
        out.push_str(if screen.sync { "" } else { "\x1b[?2026l" });
        if self.screen.links.active != 0 {
            self.screen.links.tell(self.screen.links.active, &mut out);
        }
        out.into_bytes()
    }

    /// The bytes that bring a terminal of `size` (columns, rows) shown `sent` (what the last of these said,
    /// then made what this one says now) to show the screen shown here: the rows that differ, the cursor, its
    /// shape and whether it is shown, the input modes (`Modes`: the keypad by `ESC =` and `ESC >`, the
    /// keyboard flags assigned to the entry on top of the stack, which its holder pushed for this), all at
    /// once (synchronized output); none, if nothing differs. A row is printed from its first column, as
    /// `replay` prints one (its CHA, its U+200B, its links each ended at the row's end, a cluster a terminal
    /// not joining it draws past the row's end as its first character), and erased past its last cell to the
    /// terminal's edge in the default pen (EL). A terminal smaller than the screen is told the part of it that
    /// it has room for (a wide character the edge cuts is not told), the cursor kept on it; on a larger one,
    /// what is outside the screen is erased. Nothing else is said, so nothing of the terminal's user is
    /// taken: no colour, title, tab stop, scroll region, character set, reset or scroll; nor anything the
    /// program asked of the terminal that is not the screen's (the bell, the clipboard, images). Of a
    /// terminal of which nothing is known (`Frame::default()`) every row and mode is told. Autowrap is not
    /// touched: no row is printed past the terminal's edge, so none scrolls it. A `sent` of another size, or of
    /// a screen of another height, is told as one of which nothing is known.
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
            let end = used(row.cells(), false).min(cols);
            let end = end.saturating_sub(usize::from(row.cells().get(end).is_some_and(Cell::is_tail)));
            let _ = write!(out, "\x1b[{};1H", y + 1);
            let (edge, told) = (cols.min(row.cells().len()), (links, Some((false, false)), (false, false, None)));
            let odd = print::<false>(row, end, edge, &mut Joiner::default(), style, told, &mut out);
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

    /// Each tab stop left of the right edge, set or cleared.
    fn tab_stops(&self, out: &mut String) {
        for col in 0..self.screen.cols() {
            let set = self.tabs.get(col) == Some(&true);
            let _ = write!(out, "\x1b[{}G{}", col + 1, if set { "\x1bH" } else { "\x1b[g" });
        }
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
    cells.len() == olds.len()
        && cells.iter().zip(olds).enumerate().all(|(x, (cell, was))| {
            (cell == was && cell.link == 0 && !cell.is_cluster())
                || (row.cell(x) == old.cell(x) && links.get(cell.link) == target(was.link))
        })
}

/// The rows of a screen, cleared first, each from its first column: a row that the next goes on from is
/// written to its end, and the next is wrapped into (a wide character that had no room in the last cell
/// leaves its gap there, but where the cursor `wait`s, which writes it over); another ends where its
/// blanks do. After a cell that is not one ASCII character the next is put by its column, but where it is
/// wrapped into, and after the last of a row that ends so the rest is erased. U+200B keeps apart two characters
/// that would read as one where they are kept as one. A cell is drawn or not as it is (`print`), the gap too (ICH
/// or ECH); protected or not as it is, or all printed in the pen's protection `fix`, and if that is one, those
/// with none printed again with none (EPA): whether they were. (`wait`: row, column, whether printed again.)
fn paint(grid: &[Row], wait: Wait, links: &Links, fix: Option<(bool, bool)>, out: &mut String) -> bool {
    let (level4, pens) = (fix.is_some_and(|fix| fix.1), fix.is_some_and(|fix| fix.0));
    let aligned = pens && plan(grid, wait).any(|(_, row, ends, _, end)| (0..end).any(|x| left(row, x, ends)));
    out.push_str(if aligned { "\x1b[m\x1b#8\x0f\x1b(B" } else { "\x1b[m\x1b[2J\x0f\x1b(B" });
    let (mut style, mut joiner) = (Style::default(), Joiner::default());
    for (y, row, ends @ (wrapped, goes_on, _), gap, end) in plan(grid, wait) {
        if !wrapped {
            let _ = write!(out, "\x1b[{};1H", y + 1);
            joiner = Joiner::default();
        }
        let how = (links, fix.map(|_| (pens, aligned)), ends);
        if (print::<true>(row, end, row.cells().len(), &mut joiner, &mut style, how, out) || aligned)
            && !goes_on
            && end < row.cells().len()
        {
            pen(&mut style, Style::default(), out);
            let _ = write!(out, "\x1b[{}G\x1b[K", end + 1);
        }
        if let Some(last) = row.cells().last().filter(|_| gap) {
            pen(&mut style, last.style, out);
            let _ = write!(out, "\x1b[{}G\x1b[{}", row.cells().len(), if last.is_drawn() { '@' } else { 'X' });
        }
    }
    if fix.is_none() {
        protect(&mut style, Style::default(), out);
    }
    // (A drawn blank by ECH, or at the row's end ICH, and an E DECALN left, which keep no pen's protection: no EPA
    // for them; DECCARA their looks.)
    let mut any = false;
    for (y, row, x, made) in unguarded(grid, wait, level4).filter(|_| pens) {
        out.push_str(if made.is_some() || std::mem::replace(&mut any, true) { "" } else { "\x1bW" });
        let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
        let made = made.zip(row.cells().get(x)).and_then(|(erase, c)| Some((erase, c, remade(c, level4)?.1)));
        let Some((erase, cell, looks)) = made else {
            again(row, x, row.cells().len(), (links, false), out);
            continue;
        };
        cell.style.sgr(out);
        let how = if x + 1 < row.cells().len() { "\x1b[X" } else { "\x1b[@" };
        out.push_str(if erase { how } else { "" });
        if !looks.is_empty() {
            let _ = write!(out, "\x1b[{};{};{0};{1}{looks}$r", y + 1, x + 1);
        }
    }
    any
}

type Wait = Option<(usize, usize, bool)>;
type Ends = (bool, bool, Option<usize>);
type Plan<'a> = (usize, &'a Row, Ends, bool, usize);

/// The rows as `paint` prints them: each with its number, `printed`'s ends, whether a gap ends it, how many are told.
fn plan(grid: &[Row], wait: Wait) -> impl Iterator<Item = Plan<'_>> {
    with_next(grid).enumerate().map(move |(y, (row, goes_on))| {
        let wide = grid.get(y + 1).and_then(|next| next.cells().first()).is_some_and(Cell::is_wide);
        let (cells, at) = (row.cells(), |x: usize| wait.filter(|wait| (wait.0, wait.1) == (y, x)));
        let gap = goes_on && wide && row.gap() && at(cells.len().saturating_sub(1)).is_none();
        let used = if goes_on { cells.len().saturating_sub(usize::from(gap)) } else { used(cells, true) };
        // (Wrapped into, a row has a character at least.)
        let wrapped = y > 0 && row.continues();
        let again = wait.filter(|wait| wait.0 == y && wait.2).map(|wait| wait.1);
        (y, row, (wrapped, goes_on, again), gap, used.max(usize::from(wrapped)).max(again.map_or(0, |x| x + 1)))
    })
}

/// The cells `paint` prints that have no protection: each with its row's number, the row, its column, and if it is
/// made without the pen (`remade`), whether by an erase still (else DECALN or `print`'s ICH made it).
fn unguarded(grid: &[Row], wait: Wait, level4: bool) -> impl Iterator<Item = (usize, &Row, usize, Option<bool>)> {
    plan(grid, wait).flat_map(move |(y, row, ends, _, end)| {
        let len = row.cells().len();
        let bare = move |(x, c): &(usize, &Cell)| !c.is_tail() && !c.is_protected() && printed(*x, c, ends, len);
        // (Not at the start of a row wrapped into, whose going on an erase would end: `print` inserts it, ICH.)
        let made = move |x, c: &Cell| match remade(c, level4) {
            Some((true, _)) => left(row, x, ends).then_some(false),
            made => made.map(|_| !(x == 0 && ends.0) || len == 1),
        };
        row.cells().iter().enumerate().take(end).filter(bare).map(move |(x, cell)| (y, row, x, made(x, cell)))
    })
}

/// The looks DECCARA gives (at level 4) a drawn blank an erase made in `cell`'s background, or an E DECALN wrote, to
/// make it `cell` (drawn: `unguarded` has a cell never drawn only where it is printed), if one so made is: whether an
/// E, and its parameters, each after a `;`.
fn remade(cell: &Cell, level4: bool) -> Option<(bool, String)> {
    let style = cell.style;
    let on =
        [(1, style.is_bold()), (4, style.underline.is_some()), (5, style.blink.is_some()), (7, style.is_reverse())];
    let ops = on.into_iter().chain([(8, style.is_hidden())]).filter_map(|(op, on)| on.then_some(op));
    let made = |mut base: Cell| {
        base.style = ops.clone().fold(base.style, |style, op| crate::change(style, op, false));
        base == cell.drawn()
    };
    let (e, looks): (bool, String) =
        (made(Cell::narrow('E', (Style::default(), 0))), ops.clone().map(|op| format!(";{op}")).collect());
    (e || made(Cell::blank(style).drawn())).then_some((e, looks)).filter(|(_, looks)| level4 || looks.is_empty())
}

/// Whether `paint` leaves cell `x` of `row` as DECALN wrote it, an E (`remade`) unprotected: none erased before it,
/// and not one `printed` whatever it is.
fn left(row: &Row, x: usize, ends: Ends) -> bool {
    let (cells, e) = (row.cells(), |c: &Cell| !c.is_protected() && remade(c, true).is_some_and(|(e, _)| e));
    let printed = printed(x, &Cell::blank(Style::default()), ends, cells.len());
    cells.get(x).is_some_and(e) && cells.iter().take(x).all(Cell::is_drawn) && !printed
}

/// Whether `print` prints cell `x` of a row `len` long: drawn, or the first of a row `wrapped` into, the last of one
/// that `goes_on` or where the cursor waits (`again`).
fn printed(x: usize, cell: &Cell, (wrapped, goes_on, again): Ends, len: usize) -> bool {
    cell.is_drawn() || (x == 0 && wrapped) || (goes_on && x + 1 == len) || again == Some(x)
}

/// How many of `cells` are up to the last but a blank of the default pen; with `drawn`, a drawn blank is one used.
fn used(cells: &[Cell], drawn: bool) -> usize {
    let blank = Cell::blank(Style::default());
    let blank = |cell: &Cell| if drawn { *cell == blank } else { cell.drawn() == blank.drawn() };
    cells.iter().rposition(|cell| !blank(cell)).map_or(0, |last| last + 1)
}

/// The pen's looks `to`, if `style` does not have them already (its protection stays as it was: `protect`).
fn pen(style: &mut Style, to: Style, out: &mut String) {
    let to = Style { flags: to.visual().flags | (style.flags & PROTECTED), ..to };
    if std::mem::replace(style, to) != to {
        to.sgr(out);
    }
}

/// The pen's protection `to`'s (DECSCA), if `style` does not have it already.
fn protect(style: &mut Style, to: Style, out: &mut String) {
    if style.protects() != to.protects() {
        style.flags ^= PROTECTED;
        let _ = write!(out, "\x1b[{}\"q", u8::from(to.protects()));
    }
}

/// Prints the cells of `row` before column `end`, from where the cursor is, in their pens and links, the row's edge
/// (where a cluster drawn past it is told by its first character) at column `edge`: after a cell that is not one ASCII
/// character the next is put by its column (CHA), and U+200B keeps apart two characters that would read as one where
/// they are kept as one (`joiner` has those printed before). With `REPLAY`, each cell's protection (`protect`), but in
/// a pen's (`fix`: whether protected, and if after DECALN, where one it `left` is not printed; a blank a row wrapped
/// into starts with, protected, is then inserted, ICH); and one not `printed` erased (EL) with what follows. Whether
/// the last is not one ASCII character, or the rest of the row is not as a reset leaves it.
fn print<const REPLAY: bool>(
    row: &Row,
    end: usize,
    edge: usize,
    joiner: &mut Joiner,
    style: &mut Style,
    (links, fix, ends): (&Links, Option<(bool, bool)>, Ends),
    out: &mut String,
) -> bool {
    let (mut odd, mut link, blank) = (false, 0, Cell::blank(Style::default()));
    // (After DECALN, a cell never drawn is erased, as any.)
    let (aligned, len) = (fix.is_some_and(|fix| fix.1), row.cells().len());
    let mut erased = if aligned { blank.drawn() } else { blank };
    for (x, cell) in row.cells().iter().enumerate().take(end).filter(|(_, cell)| !cell.is_tail()) {
        if REPLAY && aligned && left(row, x, ends) {
            odd = true;
            continue;
        }
        if REPLAY && !printed(x, cell, ends, len) {
            if std::mem::replace(&mut erased, *cell) != *cell {
                pen(style, cell.style, out);
                let _ = write!(out, "\x1b[{}G\x1b[K", x + 1);
            }
            odd = true;
            continue;
        }
        if std::mem::take(&mut odd) {
            let _ = write!(out, "\x1b[{}G", x + 1);
        }
        if std::mem::replace(&mut link, cell.link) != cell.link {
            links.tell(link, out);
        }
        if REPLAY && fix.is_none() {
            protect(style, cell.style, out);
        }
        pen(style, cell.style, out);
        let text = told(row.str(cell), edge.saturating_sub(x));
        if joiner.apart(text) {
            out.push('\u{200b}');
        }
        out.push_str(text);
        odd = !(text.len() == 1 && text.is_ascii());
        let inserts = x == 0 && ends.0 && len > 1 && !cell.is_protected() && remade(cell, true).is_some_and(|m| !m.0);
        if REPLAY && fix.is_some_and(|fix| fix.0) && inserts {
            out.push_str("\x1b[1G\x1b[@");
            (odd, erased) = (true, blank.drawn());
        }
    }
    if link != 0 {
        links.tell(0, out);
    }
    odd || erased != blank
}

/// Saves `cursor` (DECSC) before the screen is painted, temporarily setting a right margin at `cursor.col`
/// if it waits to wrap at an interior column so the saved wrap survives replay; resets DECLRMM and DECOM afterward.
fn save_cursor(cursor: Cursor, (rows, cols): (usize, usize), level4: bool, out: &mut String) {
    let (row, col) = (cursor.row.min(rows.saturating_sub(1)), cursor.col.min(cols.saturating_sub(1)));
    let interior = level4 && cursor.wrap && cursor.col > 0 && cursor.col + 1 < cols;
    let waits = cursor.wrap && (cursor.col + 1 == cols || interior);
    if interior {
        let _ = write!(out, "\x1b[?69h\x1b[1;{}s", col + 1);
    }
    let on = if cursor.origin { 'h' } else { 'l' };
    let _ = write!(out, "\x1b[?6{on}\x1b[{};{}H", row + 1, col + 1);
    if waits {
        out.push_str("\x0f\x1b(B ");
    }
    cursor.style.sgr(out);
    let ([g0, g1], set) = (cursor.graphics.map(|graphics| if graphics { '0' } else { 'B' }), cursor.shift);
    let _ = write!(out, "\x1b({g0}\x1b){g1}{}", if set { '\x0e' } else { '\x0f' });
    out.push_str(if cursor.style.protects() { "\x1b[1\"q\x1b7\x1b[0\"q" } else { "\x1b7" });
    if interior {
        out.push_str("\x1b[?69l");
    }
    if cursor.origin {
        out.push_str("\x1b[?6l");
    }
}

/// The character a cursor waiting at `(row, col)` of `grid` prints again (`again`): none in a wide character's first
/// half or a gap, where it would not wait.
fn redrawn(grid: &[Row], (row, col, _): (usize, usize, bool)) -> Option<&Cell> {
    let row = grid.get(row).filter(|row| !row.gap() || col + 1 < row.cells().len())?;
    let tail = row.cells().get(col).filter(|cell| !cell.is_wide())?.is_tail();
    row.cells().get(col.saturating_sub(usize::from(tail)))
}

/// Puts the cursor at `(row, col, waits)` with origin top `top` and horizontal margins `(left, right)`:
/// origin mode and place, or DECRC (`restore`) and column moves; its wait to wrap, DECRC's (`restore`'s last) or by
/// its character printed again, protected as it is (`links`' second) or in the pen's protection.
fn place(
    grid: &[Row],
    cursor: Cursor,
    (row, col, waits): (usize, usize, bool),
    (top, (left, right)): (usize, (usize, usize)),
    restore: Option<(usize, bool, bool)>,
    links: (&Links, bool),
    out: &mut String,
) {
    let wide_head = grid.get(row).and_then(|r| r.cells().get(col)).is_some_and(Cell::is_wide);
    let mut already_waits = false;
    if let Some((from, waited, from_saved)) = restore {
        // (CUF and CUB, as Alacritty's CHA would put the cursor into the region; a wait ended by a step back.)
        out.push_str("\x1b8");
        match from.cmp(&col) {
            std::cmp::Ordering::Less => _ = write!(out, "\x1b[{}C", col - from),
            std::cmp::Ordering::Greater => _ = write!(out, "\x1b[{}D", from - col),
            std::cmp::Ordering::Equal if waited && waits && (wide_head || from_saved) => already_waits = true,
            std::cmp::Ordering::Equal if waited => {
                out.push_str(if from == right + 1 { "\x1b[C" } else { "\x1b[D\x1b[C" })
            }
            std::cmp::Ordering::Equal => {}
        }
    } else {
        let (on, at_row, at_col) =
            if cursor.origin { ('h', row.saturating_sub(top), col.saturating_sub(left)) } else { ('l', row, col) };
        let _ = write!(out, "\x1b[?6{on}\x1b[{};{}H", at_row + 1, at_col + 1);
    }
    let row =
        grid.get(row).filter(|cells| waits && !already_waits && !cells.cells().get(col).is_some_and(Cell::is_wide));
    let edge = if col <= right { right + 1 } else { row.map_or(0, |cells| cells.cells().len()) };
    if let Some(row) = row {
        again(row, col, edge, links, out);
    }
}

/// Prints again the character at column `col` of `row` (the first half's, if it is a second), the cursor being
/// there, in its looks, link and, with `protect`, protection (DECSCA, left so), the row's edge at `edge`.
fn again(row: &Row, col: usize, edge: usize, (links, protect): (&Links, bool), out: &mut String) {
    let tail = row.cells().get(col).is_some_and(Cell::is_tail);
    let x = col.saturating_sub(usize::from(tail));
    let Some(cell) = row.cells().get(x) else { return };
    // (U+200B if the character before would take it into its own, as in `paint`.)
    let mut joiner = Joiner::default();
    let before = row.cells().iter().take(x).rev().find(|cell| !cell.is_tail());
    joiner.apart(before.map(|cell| row.str(cell)).unwrap_or_default());
    let joins = joiner.apart(row.str(cell));
    out.push_str(if tail { "\x08" } else { "" });
    out.push_str(if protect && cell.is_protected() { "\x1b[1\"q" } else { "" });
    cell.style.sgr(out);
    if cell.link != 0 {
        links.tell(cell.link, out);
    }
    let text = told(row.str(cell), edge.saturating_sub(x));
    let _ = write!(out, "\x0f\x1b(B{}{text}", if joins { "\u{200b}" } else { "" });
    if cell.link != 0 {
        links.tell(0, out);
    }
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

/// Where `cursor` is put on `grid`, the scroll region being `top` to `bottom` and `h_margins` (with `clamp_h`
/// bounding origin-mode columns), and whether it waits to wrap there: past the edge, at the edge, as DECRC
/// brings it back; in origin mode outside the region, at its edge.
fn at(
    grid: &[Row],
    cursor: Cursor,
    (top, bottom): (usize, usize),
    (left, right): (usize, usize),
    edge_right: usize,
    keep_wrap: bool,
) -> (usize, usize, bool) {
    let (rows, cols) = (grid.len(), grid.first().map_or(1, |row| row.cells().len()));
    let (low, high) = if cursor.origin { (top, bottom) } else { (0, rows) };
    let (l, r) = if cursor.origin { (left, right) } else { (0, cols) };
    let row = cursor.row.max(low).min(high).min(rows.saturating_sub(1));
    let col = cursor.col.max(l).min(r).min(cols.saturating_sub(1));
    let edge = if cursor.col <= edge_right { edge_right + 1 } else { cols };
    // (One past the right margin, at the region's edge, where it wraps from as it would.)
    (
        row,
        col,
        cursor.wrap
            && (cursor.col + 1 == edge || keep_wrap)
            && (col == cursor.col || (cursor.origin && cursor.col > r)),
    )
}
