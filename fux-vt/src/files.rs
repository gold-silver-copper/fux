//! The pane-file codec: turning a terminal's screens, modes and marks
//! into the text formats fux writes to a pane folder, and reading
//! them back. No filesystem I/O happens here, so the same formats travel over
//! disk files, memory, or a network stream.

#[cfg(test)]
use crate::Screen;
use crate::grid::{CLUSTER_MAX, Cell, Grid, Row, append_char};
use crate::width::{Joiner, width};
use crate::{
    CellPx, CellRef, Color, Colours, CursorShape, Links, Mark, MarkKind, Modes, MouseMode, Palette, Picture, SIZE_MAX,
    Slot, Style, Term, URI_MAX, Which, apply_sgr, ascii_run, colour, with_next,
};
use alloc::{format, string::String, vec::Vec};
use core::fmt::{self, Write as _};
use core::num::NonZeroU16;
use core::str::FromStr;

/// The most bytes of links (OSC 8) a row of `screen.styled` has: past them, its links are none.
const LINKS_ROW_MAX: usize = 8 << 10;
/// A screen as its files tell it: its rows as plain text (a line each, blanks at the end cut) and with
/// their looks; `lines`, how many lines are before its first row (the pane's text's, on the main screen;
/// 0 on the alternate one, which is in no text), then the rows that go on; its `pictures`; and its
/// cursor, `ROW COL shown|hidden SHAPE`.
pub struct Files {
    pub screen: String,
    pub styled: String,
    pub lines: String,
    pub pictures: String,
    pub cursor: String,
}

/// What a screen's files say: the main one's, or the alternate one's while a program has it.
pub fn render(term: &Term, which: Which) -> Option<Files> {
    let (grid, screen) = (grid(term, which)?, text(term, which)?);
    let alt = which == Which::Alt;
    let top = if alt { 0 } else { term.tail.lines };
    let (palette, links) = (&term.palette, &term.screen.links);
    let styled = lines(grid, |row, goes_on, out| row_styled(row, goes_on, palette, links, out));
    // (Behind the alternate screen, the main one's cursor is the one saved for it to come back to.)
    let at = if term.screen.is_alt() && !alt { term.screen.main.saved } else { term.screen.cursor };
    let shown = if term.screen.cursor_shown { "shown" } else { "hidden" };
    let cursor = format!("{} {} {shown} {}\n", at.row, at.col, term.screen.cursor_shape.number());
    // (A picture's rows that went off the top are counted still: its first row is then above row 0.
    // Its last two numbers are its cells, in pixels.)
    let list = if alt { &term.screen.alt.pictures } else { &term.screen.main.pictures };
    let placed = |p: &Picture| {
        let row = if p.off > 0 { format!("-{}", p.off) } else { format!("{}", p.row) };
        format!("pic-{}.sixel {row} {} {} {} {} {}\n", p.id, p.col, p.cols, p.rows + p.off, p.cell.0, p.cell.1)
    };
    let pictures: String = list.iter().filter(|p| p.row < grid.len()).map(placed).collect();
    Some(Files { screen, styled, lines: goes_on(format!("{top}\n"), term, grid, !alt), pictures, cursor })
}

/// A screen's plain text alone, as `render` gives it in `Files::screen`: the main one's, or the alternate
/// one's while a program has it.
pub fn text(term: &Term, which: Which) -> Option<String> {
    Some(lines(grid(term, which)?, row_text))
}

/// The rows of the main screen, or of the alternate one while a program has it.
fn grid(term: &Term, which: Which) -> Option<&Grid> {
    match which {
        Which::Main => Some(&term.screen.main.grid),
        Which::Alt => term.screen.is_alt().then_some(&term.screen.alt.grid),
    }
}

/// What a pane's files say of the screen it shows: its rows (`screen.styled`, `cols` wide), its
/// cursor (`cursor`) and how input is to be sent to its program (`modes`). A reader's side of
/// `render` and `modes`.
#[derive(Default)]
pub struct Shown {
    /// The rows of cells, with their looks, and the targets of their links.
    rows: Vec<Row>,
    links: Links,
    /// Where the cursor is, if it is shown: on one of the rows, and inside `cols`.
    pub cursor: Option<(usize, usize)>,
    pub shape: CursorShape,
    pub modes: Modes,
}

impl Shown {
    pub fn read(styled: &str, cols: usize, cursor: &str, modes: &str) -> Shown {
        let (rows, links) = read_rows(styled, cols);
        let mut words = cursor.split_whitespace();
        let mut place = || words.next().and_then(|n| n.parse::<usize>().ok());
        let (row, col) = (place(), place());
        let shown = words.next() == Some("shown");
        let cursor =
            row.filter(|row| shown && *row < rows.len()).map(|row| (row, col.unwrap_or(0).min(cols.saturating_sub(1))));
        let shape = words.next().and_then(|shape| CursorShape::of(shape.parse().ok()?)).unwrap_or_default();
        Shown { rows, links, cursor, shape, modes: Modes::parse(modes) }
    }

    pub fn cell_at(&self, row: usize, col: usize) -> Option<CellRef<'_>> {
        self.rows.get(row)?.linked(col, Some(&self.links))
    }
}

/// The screen a `styled` text says, `cols` wide and of as many rows as it has lines: cells, looks and links.
#[cfg(test)]
pub(crate) fn read_screen(styled: &str, cols: usize) -> Screen {
    let (rows, links) = read_rows(styled, cols);
    Screen::from_rows(rows, cols, links)
}

/// Decodes `styled` in one pass straight into `(rows, links)`, up to `SIZE_MAX` rows of width `cols.clamp(1, SIZE_MAX)`.
fn read_rows(styled: &str, cols: usize) -> (Vec<Row>, Links) {
    let width = cols.clamp(1, SIZE_MAX);
    let mut links = Links::default();
    let mut rows: Vec<Row> =
        styled.lines().take(SIZE_MAX).map(|line| decode_row(line, width, cols == 0, &mut links)).collect();
    if rows.is_empty() {
        rows.push(Row::default().end(width, Cell::DEFAULT, false, false));
    }
    (rows, links)
}

/// Parses an SGR sequence starting right after `\x1b[`, returning bytes consumed (including `m`) if valid.
fn parse_sgr_from(sgr: &str, style: &mut Style, params: &mut [(u16, bool); 32]) -> Option<usize> {
    let (mut len, mut val, mut sub) = (0usize, 0u16, false);
    for (i, b) in sgr.bytes().enumerate() {
        match b {
            b'0'..=b'9' => val = val.saturating_mul(10).saturating_add(u16::from(b - b'0')),
            b';' | b':' => {
                if let Some(slot) = params.get_mut(len) {
                    *slot = (val, sub);
                }
                (len, val, sub) = (len + 1, 0, b == b':');
            }
            b'm' => {
                if len < 32
                    && let Some(slot) = params.get_mut(len)
                {
                    *slot = (val, sub);
                    apply_sgr(style, params.get(..len + 1).unwrap_or_default());
                }
                return Some(i + 1);
            }
            _ => return None,
        }
    }
    None
}

/// Decodes one line of `screen.styled` directly into a `Row`, validating canonical OSC 8 links in the same pass.
fn decode_row(mut rest: &str, cols: usize, zero_cols: bool, links: &mut Links) -> Row {
    let mut row = Row::default().end(cols, Cell::DEFAULT, false, false);
    let mut params = [(0u16, false); 32];
    let (mut col, mut style, mut link, mut joiner, mut last_col) =
        (0usize, Style::DEFAULT, 0u16, Joiner::default(), None);
    let (mut open, mut canonical, mut markup, mut previous, mut has_text) = (false, true, 0usize, "", false);
    while let Some(&b0) = rest.as_bytes().first() {
        if matches!(b0, b' '..=b'~') && !joiner.joins_ascii() {
            let run = ascii_run(rest.as_bytes());
            let (chunk, tail) = rest.split_at(run);
            let take = run.min(cols.saturating_sub(col));
            if take > 0 {
                row.put_ascii(col, chunk.as_bytes().get(..take).unwrap_or_default(), (style, link));
            }
            last_col = (col + run <= cols).then_some(col + run - 1);
            col = (col + run).min(cols);
            joiner = Joiner::of_ascii(chunk.as_bytes().last().copied().unwrap_or(b' '));
            has_text = true;
            rest = tail;
            continue;
        }
        if b0 == 0x1b {
            if let Some(sgr) = rest.strip_prefix("\x1b[")
                && let Some(used) = parse_sgr_from(sgr, &mut style, &mut params)
            {
                rest = sgr.get(used..).unwrap_or_default();
                continue;
            }
            if let Some(uri) = rest
                .strip_prefix("\x1b]8;;")
                .and_then(|uri| {
                    let end = uri.bytes().take(URI_MAX + 1).position(|b| b == 0x1b)?;
                    uri.get(end..)?.starts_with("\x1b\\").then(|| uri.get(..end)).flatten()
                })
                .filter(|uri| uri.bytes().all(|b| matches!(b, 0x21..=0x7e)))
            {
                canonical &= open == uri.is_empty()
                    && if open { has_text } else { Links::valid(uri) && (has_text || previous != uri) };
                if !uri.is_empty() {
                    previous = uri;
                }
                (has_text, open, markup) = (false, !uri.is_empty(), markup + uri.len() + 7);
                link = if canonical && markup <= LINKS_ROW_MAX && !uri.is_empty() {
                    links.find(uri).unwrap_or(0)
                } else {
                    0
                };
                rest = rest.get(uri.len() + 7..).unwrap_or_default();
                continue;
            }
            if rest.starts_with("\x1b]8") {
                canonical = false;
            }
        }
        let Some(c) = rest.chars().next() else { break };
        rest = rest.get(c.len_utf8()..).unwrap_or_default();
        has_text = true;
        let c = if c.is_control() { '?' } else { c };
        let (joins, columns) = joiner.step(c);
        if joins {
            if let Some(lc) = last_col
                && let Some(cell) = row.raw(lc)
            {
                let mut buf = [0u8; CLUSTER_MAX + 4];
                if let Some(grown) = append_char(&mut buf, row.str(&cell), c) {
                    let (wide, cell_pen) = (width(grown) == 2, (cell.drawn().style, cell.link));
                    if wide && !cell.is_wide() {
                        if zero_cols {
                            continue;
                        }
                        if lc + 2 > cols {
                            row.fill(lc..lc + 1, Cell::blank(cell.style));
                            (col, last_col) = (cols, None);
                        } else if row.kept(grown, true, |x| x == lc || x == lc + 1).0.len() == grown.len() {
                            row.put(lc, grown, true, cell_pen);
                            col = lc + 2;
                        }
                    } else {
                        row.put(lc, grown, wide, cell_pen);
                    }
                }
            }
        } else if columns == 0 || col >= cols || (columns == 2 && zero_cols) {
            last_col = None;
        } else if columns == 2 && col + 1 == cols {
            row.fill(col..col + 1, Cell::blank(style));
            (col, last_col) = (cols, None);
        } else {
            let mut buf = [0u8; 4];
            c.encode_utf8(&mut buf);
            row.put_char(col, buf, columns == 2, (style, link));
            (last_col, col) = (Some(col), col + columns);
        }
    }
    if !(canonical && !open && markup <= LINKS_ROW_MAX) {
        row.clear_links();
    }
    row
}

impl Modes {
    /// The modes `words` says (a reader's side of `modes`): of the mouse reports, as `modes` spells them, the first
    /// of `MouseMode::ALL` (whose numbers go up), whatever their order; of the keyboard flags, the first parseable
    /// `keys` value.
    pub fn parse(words: &str) -> Modes {
        let (mut modes, mut mouse, mut keys) = (Modes::default(), None, None);
        for word in words.split_whitespace() {
            if let Some((.., on)) = modes.switches().into_iter().find(|switch| switch.1 == word) {
                *on = true;
            }
            let number = word.strip_prefix("mouse").filter(|n| !n.starts_with(['+', '0'])).and_then(|n| n.parse().ok());
            mouse = mouse.into_iter().chain(number.and_then(MouseMode::of)).min_by_key(|mouse| *mouse as u16);
            keys = keys.or_else(|| word.strip_prefix("keys")?.parse().ok());
        }
        Modes { mouse: mouse.unwrap_or_default(), keys: keys.unwrap_or(0), ..modes }
    }
}

/// How input is to be sent to the program, as words: what the `modes` file says.
pub fn modes(term: &Term) -> String {
    let (mut modes, mut out) = (term.screen.modes(), String::new());
    modes.switches().into_iter().filter(|switch| *switch.2).for_each(|(_, name, _)| _ = write!(out, "{name} "));
    let _ = modes.mouse.number().map(|mouse| write!(out, "mouse{mouse} "));
    // And the keyboard flags a program asked for (the kitty protocol), as a number.
    let _ = (modes.keys != 0).then(|| write!(out, "keys{} ", modes.keys));
    out.pop();
    out
}

/// A line of a pane's `ctl` (FORMAT 3): what its holder is asked to do.
#[derive(Clone, PartialEq, Debug)]
pub enum Ctl {
    /// `kill [SIGNAL]`: the program hung up, or (a number from 1) sent a signal.
    Kill(Option<i32>),
    /// `resize COLS ROWS [CELLW CELLH]`: the size, each 1 to `SIZE_MAX`, and the cell of the viewer's terminal,
    /// each 1 to 65535, if it knows it; decimal digits, with no sign and no 0 before them.
    Resize { cols: NonZeroU16, rows: NonZeroU16, cell: Option<CellPx> },
    /// `colours FG BG C0 … C15`: each `#rrggbb`, or `-` when not known.
    Colours(Colours),
    /// `notify TEXT`: one line (a line break in it is written as a space).
    Notify(String),
}

impl fmt::Display for Ctl {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ctl::Kill(None) => out.write_str("kill"),
            Ctl::Kill(Some(n)) => write!(out, "kill {n}"),
            Ctl::Resize { cols, rows, cell } => {
                write!(out, "resize {cols} {rows}")?;
                cell.map_or(Ok(()), |CellPx { w, h }| write!(out, " {w} {h}"))
            }
            Ctl::Colours(colours) => {
                out.write_str("colours")?;
                let all = [colours.foreground, colours.background].into_iter().chain(colours.palette);
                all.into_iter().try_for_each(|c| match c {
                    Some([r, g, b]) => write!(out, " #{r:02x}{g:02x}{b:02x}"),
                    None => out.write_str(" -"),
                })
            }
            Ctl::Notify(text) => {
                out.write_str("notify")?;
                // (A line break, `\r\n` as one, is a space.)
                text.split("\r\n").flat_map(|text| text.split(['\n', '\r'])).try_for_each(|line| write!(out, " {line}"))
            }
        }
    }
}

impl FromStr for Ctl {
    type Err = &'static str;

    fn from_str(line: &str) -> Result<Ctl, &'static str> {
        let mut words = line.split_whitespace();
        let number = |word: &str| word.parse::<NonZeroU16>().ok().filter(|_| !word.starts_with(['+', '0']));
        Ok(match words.next() {
            // (The words after `notify`, as they are.)
            Some("notify") => Ctl::Notify(line.trim_start().strip_prefix("notify").unwrap_or_default().trim().into()),
            Some("kill") => match (words.next(), words.next()) {
                (None, _) => Ctl::Kill(None),
                (Some(n), None) => {
                    Ctl::Kill(Some(n.parse().ok().filter(|n| *n > 0).ok_or("a signal is a number from 1")?))
                }
                _ => return Err("kill takes one SIGNAL, a number, or none"),
            },
            Some("resize") => {
                // (The text says `SIZE_MAX`: it is 500.)
                const _: () = assert!(SIZE_MAX == 500);
                let wrong = "resize takes COLS ROWS, each 1 to 500, and then CELLW CELLH, each 1 to 65535, or none";
                let side = |word: Option<&str>| {
                    word.and_then(number).filter(|n| usize::from(n.get()) <= SIZE_MAX).ok_or(wrong)
                };
                let (cols, rows) = (side(words.next())?, side(words.next())?);
                let cell = match [(); 3].map(|()| words.next().map(number)) {
                    [None, ..] => None,
                    [Some(Some(w)), Some(Some(h)), None] => Some(CellPx { w, h }),
                    _ => return Err(wrong),
                };
                Ctl::Resize { cols, rows, cell }
            }
            Some("colours") => {
                let wrong = "colours takes FG BG C0 to C15, 18 in all, each #rrggbb or -";
                let mut next = || match words.next().ok_or(wrong)? {
                    "-" => Ok(None),
                    word => colour(word).filter(|_| word.len() == 7 && word.starts_with('#')).map(Some).ok_or(wrong),
                };
                let (foreground, background, mut palette) = (next()?, next()?, [None; 16]);
                palette.iter_mut().try_for_each(|slot| next().map(|colour| *slot = colour))?;
                let colours = Ctl::Colours(Colours { foreground, background, palette });
                words.next().is_none().then_some(colours).ok_or(wrong)?
            }
            _ => {
                return Err(
                    "not a command (kill [SIGNAL], resize COLS ROWS [CELLW CELLH], colours FG BG C0..C15, notify TEXT)",
                );
            }
        })
    }
}

/// The shell's marks formatted for the `marks` file: `LINE AT KIND [CODE]`.
pub fn marks(term: &Term) -> String {
    let mut out = String::new();
    for Mark { line, byte, kind } in term.marks() {
        let (name, exit) = match kind {
            MarkKind::Prompt => ("prompt", None),
            MarkKind::Command => ("command", None),
            MarkKind::Output => ("output", None),
            MarkKind::End(exit) => ("end", exit),
        };
        let _ = write!(out, "{line} {byte} {name}");
        let _ = exit.map(|code| write!(out, " {code}"));
        out.push('\n');
    }
    out
}

/// The text of `row`: a wrapped row keeps its trailing spaces (excluding a trailing gap).
pub(crate) fn row_text(row: &Row, goes_on: bool, out: &mut String) {
    let cells = row.cells();
    let limit = row.len() - usize::from(goes_on && row.gap());
    let stored = cells.get(..limit.min(cells.len())).unwrap_or_default();
    if goes_on {
        row.push_text(stored, out);
        out.extend(core::iter::repeat_n(' ', limit.saturating_sub(stored.len())));
    } else {
        let used = stored.iter().rposition(|cell| !cell.is_space()).map_or(0, |last| last + 1);
        row.push_text(stored.get(..used).unwrap_or_default(), out);
    }
}

/// The rows of a screen, each on a line as `row` writes it (with whether the next goes on from it).
fn lines(grid: &Grid, mut row: impl FnMut(&Row, bool, &mut String)) -> String {
    let mut out = String::new();
    for (cells, goes_on) in with_next(grid.iter()) {
        row(cells, goes_on, &mut out);
        out.push('\n');
    }
    out
}

/// A row with its looks, from the default style to the default style, and no line's end: text, SGR codes and links
/// (OSC 8) only. `palette` has the colours the program set: a cell that has such a palette number or default is
/// told in that colour (direct colour), so with a background of its own every cell of the screen has it, the blank
/// ones too, and every row is as long as the screen is wide. The cell a wide character left empty at the row's end
/// is told too, if it has a look (it is no text: U+200B before it says so). A link is told (`Links::tell`) where
/// it starts, and ended where it does (before the next is told) or the row ends, if its row has room for
/// both (`LINKS_ROW_MAX`): a link with none is told as none, on each of its cells.
fn row_styled(row: &Row, goes_on: bool, palette: &Palette, links: &Links, out: &mut String) {
    let cells = row.cells();
    let mut joiner = Joiner::default();
    let plain = Style::DEFAULT;
    let has_palette = !palette.is_empty();
    let own = |color: Color, default: Option<Slot>| {
        if !has_palette {
            return color;
        }
        let slot = match color {
            Color::Default => default,
            Color::Indexed(n) => Some(Slot::Indexed(n)),
            Color::Rgb(..) => None,
        };
        slot.and_then(|slot| palette.get(slot)).map_or(color, |[r, g, b]| Color::Rgb(r, g, b))
    };
    // (A blank at a row's end is not told for a foreground of its own alone: it shows none.)
    let blank = Cell::blank(plain).with_style(Style { fg: own(Color::Default, Some(Slot::Foreground)), ..plain });
    // (An underline with no colour of its own has the text's; a cell's protection is not told.)
    let look_style = |style: Style| {
        if !has_palette {
            return style.visual();
        }
        let Style { fg, bg, ul, .. } = style;
        let (fg, bg, ul) = (own(fg, Some(Slot::Foreground)), own(bg, Some(Slot::Background)), own(ul, None));
        Style { fg, bg, ul, ..style.visual() }
    };
    let look = |cell: &Cell| {
        let cell = if cell.is_gap() { Cell::space(cell.style) } else { *cell };
        cell.with_style(look_style(cell.style))
    };
    // (A row that goes on in the next keeps the blanks at its end, as in `plain`.)
    let gap = row.len().checked_sub(1).and_then(|last| cells.get(last)).filter(|c| goes_on && c.is_gap());
    let custom_bg = has_palette && own(Color::Default, Some(Slot::Background)) != Color::Default;
    let used = match (goes_on, custom_bg) {
        (true, _) => row.len() - usize::from(gap.is_some()),
        (false, true) => row.len(),
        (false, false) => cells.iter().rposition(|c| look(c) != blank).map_or(0, |last| last + 1),
    };
    let gap = gap.filter(|cell| look(cell) != blank);
    let (mut style, mut link, mut markup) = (plain, 0, 0);
    let cells = (0..used).map(|x| (cells.get(x).unwrap_or(&Cell::DEFAULT), false)).chain(gap.map(|gap| (gap, true)));
    for (cell, gap) in cells.filter(|(cell, _)| !cell.is_tail()) {
        let (now, id) = (look_style(cell.style), cell.link);
        if id != link {
            if core::mem::take(&mut link) != 0 {
                links.tell(0, out);
            }
            if let Some(uri) = links.get(id).filter(|uri| markup + uri.len() + 14 <= LINKS_ROW_MAX) {
                (link, markup) = (id, markup + uri.len() + 14);
                links.tell(link, out);
            }
        }
        if now != style {
            style = now;
            style.sgr(out);
        }
        if gap {
            out.push('\u{200b}');
        }
        // Two characters that would read back as one are kept apart by U+200B, which
        // takes no room and is no part of either.
        let text = row.str(cell);
        if joiner.apart(text) {
            out.push('\u{200b}');
        }
        out.push_str(text);
    }
    if style != plain {
        out.push_str("\x1b[m");
    }
    if link != 0 {
        links.tell(0, out);
    }
}

/// Adds the rows of a screen that go on from the row above (the text wrapped into them) to `out` as a line of
/// numbers from 0: what its text cannot say. The main screen's first row may go on from history's last line.
fn goes_on(mut out: String, term: &Term, grid: &Grid, main: bool) -> String {
    let open = term.tail.open.is_some() && main;
    let rows = grid.iter().enumerate().filter(|(y, row)| row.continues() && (*y > 0 || open));
    rows.enumerate().for_each(|(i, (y, _))| _ = write!(out, "{}{y}", if i == 0 { "" } else { " " }));
    out + "\n"
}
