//! The pane-file codec: turning a terminal's screens, modes and marks
//! into the text formats fux writes to a pane folder, and reading
//! them back. No filesystem I/O happens here, so the same formats travel over
//! disk files, memory, or a network stream.

use crate::grid::{Cell, Row};
use crate::width::Joiner;
use crate::{
    CellPx, CellRef, Color, Colours, CursorShape, Links, Mark, MarkKind, Modes, MouseMode, Palette, SIZE_MAX, Screen,
    Slot, Style, Term, URI_MAX, colour, with_next,
};
use std::fmt::{self, Write as _};
use std::str::FromStr;

/// The most bytes of links (OSC 8) a row of `screen.styled` has: past them, its links are none.
const LINKS_ROW_MAX: usize = 8 << 10;
/// A screen as its files tell it: its rows as plain text (a line each, blanks at the end cut) and with
/// their looks; `lines`, how many lines are before its first row (the pane's text's, on the main screen;
/// 0 on the alternate one, which is in no text), then the rows that go on; and its cursor, `ROW COL
/// shown|hidden SHAPE`.
pub struct Files {
    pub screen: String,
    pub styled: String,
    pub lines: String,
    pub cursor: String,
}

/// What a screen's files say: the main one's, or (`alt`) the alternate one's while a program has it.
pub fn render(term: &Term, alt: bool) -> Option<Files> {
    if alt && !term.screen.is_alt() {
        return None;
    }
    let grid = if alt { &term.screen.alt.grid } else { &term.screen.main.grid };
    let top = if alt { 0 } else { term.tail.lines };
    let (screen, lines) = (text(grid), format!("{top}\n{}\n", goes_on(term, grid, !alt)));
    // (Behind the alternate screen, the main one's cursor is the one saved for it to come back to.)
    let at = if term.screen.is_alt() && !alt { term.screen.main.saved } else { term.screen.cursor };
    let shown = if term.screen.cursor_shown { "shown" } else { "hidden" };
    let cursor = format!("{} {} {shown} {}\n", at.row, at.col, term.screen.cursor_shape.number());
    Some(Files { screen, styled: looks(grid, &term.palette, &term.screen.links), lines, cursor })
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
        let Screen { main, links, .. } = read_screen(styled, cols);
        let rows = main.grid.into_rows();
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
pub(crate) fn read_screen(styled: &str, cols: usize) -> Screen {
    let mut term = Term::sized(cols, styled.lines().count(), false);
    for (row, line) in styled.lines().enumerate().take(SIZE_MAX) {
        // A row's links are kept if each is ended before the next opens and in its row, and they are
        // within its bound (the terminal reads their targets as it reads a program's), else dropped.
        let text = match read_row(line, true) {
            (text, true) => text,
            _ => read_row(line, false).0,
        };
        term.feed(format!("\x1b[{};1H\x1b[m\x1b]8;;\x1b\\{text}", row + 1).as_bytes());
        term.feed(format!("\x1b[{};{}H\x1b[m\x1b[K", row + 1, term.screen.cols()).as_bytes());
    }
    if cols > 0 {
        let (cols, rows) = (term.screen.cols().saturating_sub(1), term.screen.rows());
        term.grid().resize(cols, rows, Cell::blank(Style::default()));
    }
    term.screen
}

/// A row of `screen.styled` as text for a terminal to read, and whether its links are as the holder writes
/// them: each opened with none open and ended in the row, within `LINKS_ROW_MAX`. The rows are text, colours
/// and (`links`, else dropped) links: anything else in a file of someone's own making is shown as `?`.
fn read_row(line: &str, links: bool) -> (String, bool) {
    let (mut text, mut open, mut canonical, mut markup) = (String::with_capacity(line.len()), false, true, 0);
    let (mut rest, mut previous, mut has_text) = (line, "", false);
    while let Some(at) = rest.find(|c: char| c.is_control()) {
        let (before, after) = rest.split_at(at);
        let colour = after.strip_prefix("\x1b[").and_then(|sgr| {
            let end = sgr.find(|c: char| !(c.is_ascii_digit() || c == ';' || c == ':'))?;
            sgr.get(end..)?.starts_with('m').then_some(2 + end + 1)
        });
        // (Its end is looked for no further than the longest target's: a row is read in one pass.)
        let link = after.strip_prefix("\x1b]8;;").and_then(|uri| {
            let end = uri.bytes().take(URI_MAX + 1).position(|b| b == 0x1b)?;
            uri.get(end..)?.starts_with("\x1b\\").then(|| uri.get(..end)).flatten()
        });
        let link = link.filter(|uri| uri.bytes().all(|b| matches!(b, 0x21..=0x7e)));
        has_text |= !before.is_empty();
        if let Some(uri) = link {
            canonical &= open == uri.is_empty()
                && if open { has_text } else { Links::valid(uri) && (has_text || previous != uri) };
            if !uri.is_empty() {
                previous = uri;
            }
            has_text = false;
            (open, markup) = (!uri.is_empty(), markup + uri.len() + 7);
        } else if after.starts_with("\x1b]8") {
            canonical = false;
        }
        let link = link.map(|uri| uri.len() + 7);
        let kept = colour.or(link.filter(|_| links));
        text.push_str(before);
        text.push_str(kept.and_then(|length| after.get(..length)).unwrap_or(if link.is_some() { "" } else { "?" }));
        let length = colour.or(link).or(after.chars().next().map(char::len_utf8)).unwrap_or(1);
        rest = after.get(length..).unwrap_or_default();
    }
    text.push_str(rest);
    (text, canonical && !open && markup <= LINKS_ROW_MAX)
}

impl Modes {
    /// The modes `words` says (a reader's side of `modes`).
    pub fn parse(words: &str) -> Modes {
        let has = |mode: &str| words.split_whitespace().any(|m| m == mode);
        let mut modes = Modes::default();
        modes.switches().into_iter().for_each(|(_, name, on)| *on = has(name));
        let mouse = [9, 1000, 1002, 1003].into_iter().find(|m| has(&format!("mouse{m}")));
        modes.mouse = mouse.and_then(MouseMode::of).unwrap_or_default();
        modes.keys = words.split_whitespace().find_map(|m| m.strip_prefix("keys")?.parse().ok()).unwrap_or(0);
        modes
    }
}

/// How input is to be sent to the program, as words: what the `modes` file says.
pub fn modes(term: &Term) -> String {
    let mut modes = term.screen.modes();
    let mouse = modes.mouse.number().map(|mouse| format!("mouse{mouse}"));
    // And the keyboard flags a program asked for (the kitty protocol), as a number.
    let keys = (modes.keys != 0).then(|| format!("keys{}", modes.keys));
    let on = modes.switches().into_iter().filter(|s| *s.2).map(|s| s.1.to_string());
    on.chain(mouse).chain(keys).collect::<Vec<String>>().join(" ")
}

/// A line of a pane's `ctl` (FORMAT 3): what its holder is asked to do. Numbers are decimal digits, with no sign
/// and no 0 before them.
#[derive(Clone, PartialEq, Debug)]
pub enum Ctl {
    /// `kill [SIGNAL]`: the program hung up, or (a number from 1) sent a signal.
    Kill(Option<i32>),
    /// `resize COLS ROWS [CELLW CELLH]`: the size, each 1 to `SIZE_MAX`, and the cell of the viewer's terminal,
    /// each 1 to 65535, if it knows it.
    Resize { cols: u16, rows: u16, cell: Option<CellPx> },
    /// `colours FG BG C0 … C15`: each `#rrggbb`, or `-` when not known.
    Colours(Colours),
    /// `notify TEXT`.
    Notify(String),
}

impl fmt::Display for Ctl {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ctl::Kill(signal) => write!(out, "kill{}", signal.map_or(String::new(), |n| format!(" {n}"))),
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
            Ctl::Notify(text) => write!(out, "notify {text}"),
        }
    }
}

impl FromStr for Ctl {
    type Err = &'static str;

    fn from_str(line: &str) -> Result<Ctl, &'static str> {
        let mut words = line.split_whitespace();
        let number = |word: &str| word.parse::<u16>().ok().filter(|_| !word.starts_with(['+', '0']));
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
                let sized = |n: u16| (1..=SIZE_MAX).contains(&usize::from(n));
                let numbers: Vec<_> = words.map(number).collect();
                let (cols, rows, cell) = match *numbers.as_slice() {
                    [Some(cols), Some(rows)] => (cols, rows, None),
                    [Some(cols), Some(rows), Some(w @ 1..), Some(h @ 1..)] => (cols, rows, Some(CellPx { w, h })),
                    _ => (0, 0, None),
                };
                if !(sized(cols) && sized(rows)) {
                    return Err(
                        "resize takes COLS ROWS, each 1 to 500, and then CELLW CELLH, each 1 to 65535, or none",
                    );
                }
                Ctl::Resize { cols, rows, cell }
            }
            Some("colours") => {
                let wrong = "colours takes FG BG C0 to C15, 18 in all, each #rrggbb or -";
                let mut told = words.map(|word| match word {
                    "-" => Ok(None),
                    _ => colour(word).filter(|_| word.len() == 7 && word.starts_with('#')).map(Some).ok_or(wrong),
                });
                let mut next = || told.next().unwrap_or(Err(wrong));
                let (foreground, background) = (next()?, next()?);
                let mut palette = [None; 16];
                for slot in &mut palette {
                    *slot = next()?;
                }
                if told.next().is_some() {
                    return Err(wrong);
                }
                Ctl::Colours(Colours { foreground, background, palette })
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
    for Mark { line, byte, kind, exit } in term.marks() {
        let name = match kind {
            MarkKind::Prompt => "prompt",
            MarkKind::Command => "command",
            MarkKind::Output => "output",
            MarkKind::End => "end",
        };
        let _ = write!(out, "{line} {byte} {name}");
        let _ = writeln!(out, "{}", exit.map_or(String::new(), |code| format!(" {code}")));
    }
    out
}

/// The text of `cells`, cells of `row` (`Row::text`): a wrapped row keeps its trailing spaces.
pub(crate) fn row_text(row: &Row, cells: &[Cell], goes_on: bool, out: &mut String) {
    let used =
        if goes_on { cells.len() } else { cells.iter().rposition(|cell| !cell.is_space()).map_or(0, |last| last + 1) };
    row.push_text(cells.get(..used).unwrap_or_default(), out);
}

fn text(grid: &[Row]) -> String {
    let mut out = String::new();
    for (row, goes_on) in with_next(grid) {
        row_text(row, row.text(goes_on), goes_on, &mut out);
        out.push('\n');
    }
    out
}

/// A screen with colours: text, SGR codes and links (OSC 8) only, each row on a line
/// that starts and ends in the default style and in no link. A colour the program set for a palette number
/// or for the two it draws with by default is told as what it set (direct colour), wherever
/// a cell has that number or that default: so with a background of its own every cell of
/// the screen has it, the blank ones too, and every row is as long as the screen is wide.
fn looks(grid: &[Row], palette: &Palette, links: &Links) -> String {
    let mut out = String::new();
    for (row, goes_on) in with_next(grid) {
        row_styled(row, goes_on, palette, links, &mut out);
        out.push('\n');
    }
    out
}

/// A row with its looks, from the default style to the default style, and no line's end.
/// `palette` has the colours the program set: a cell that has such a palette number or default
/// is told in that colour. The cell a wide character left empty at the row's end is told
/// too, if it has a look (it is no text: U+200B before it says so). A link is told (`Links::tell`) where
/// it starts, and ended where it does (before the next is told) or the row ends, if its row has room for
/// both (`LINKS_ROW_MAX`): a link with none is told as none, on each of its cells.
fn row_styled(row: &Row, goes_on: bool, palette: &Palette, links: &Links, out: &mut String) {
    let cells = row.cells();
    let mut joiner = Joiner::default();
    let plain = Style::default();
    let own = |color: Color, default: Option<Slot>| {
        let slot = match color {
            Color::Default => default,
            Color::Indexed(n) => Some(Slot::Indexed(n)),
            Color::Rgb(..) => None,
        };
        slot.and_then(|slot| palette.get(slot)).map_or(color, |[r, g, b]| Color::Rgb(r, g, b))
    };
    // (A blank at a row's end is not told for a foreground of its own alone: it shows none.)
    let blank = Cell::blank(plain).with_style(Style { fg: own(Color::Default, Some(Slot::Foreground)), ..plain });
    // (An underline with no colour of its own has the text's.)
    let look = |cell: &Cell| {
        let Style { fg, bg, ul, .. } = cell.style;
        let (fg, bg, ul) = (own(fg, Some(Slot::Foreground)), own(bg, Some(Slot::Background)), own(ul, None));
        cell.with_style(Style { fg, bg, ul, ..cell.style })
    };
    // (A row that goes on in the next keeps the blanks at its end, as in `plain`.)
    let gap = cells.last().filter(|_| goes_on && row.gap());
    let used = match goes_on {
        true => cells.len() - usize::from(gap.is_some()),
        false => cells.iter().rposition(|c| look(c) != blank).map_or(0, |last| last + 1),
    };
    let gap = gap.filter(|cell| look(cell) != blank);
    let (mut style, mut link, mut markup) = (plain, 0, 0);
    for cell in cells.iter().take(used).chain(gap).filter(|cell| !cell.is_tail()) {
        let (now, id) = (look(cell).style, cell.link);
        if id != link {
            if std::mem::take(&mut link) != 0 {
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
        if gap.is_some_and(|gap| std::ptr::eq(gap, cell)) {
            out.push('\u{200b}');
        }
        // Two characters that would read back as one are kept apart by U+200B, which
        // takes no room and is no part of either.
        let mut chars = row.str(cell).chars();
        if let Some(first) = chars.next()
            && joiner.joins(first)
        {
            out.push('\u{200b}');
            joiner = Joiner::default();
            joiner.joins(first);
        }
        chars.for_each(|c| _ = joiner.joins(c));
        out.push_str(row.str(cell));
    }
    if style != plain {
        out.push_str("\x1b[m");
    }
    if link != 0 {
        links.tell(0, out);
    }
}

/// The rows of a screen that go on from the row above (the text wrapped into them), as numbers
/// from 0: what its text cannot say. The main screen's first row may go on from history's last line.
fn goes_on(term: &Term, grid: &[Row], main: bool) -> String {
    let open = term.tail.open.is_some() && main;
    let rows = grid.iter().enumerate().filter(|(y, row)| row.continues() && (*y > 0 || open));
    rows.map(|(y, _)| y.to_string()).collect::<Vec<String>>().join(" ")
}
