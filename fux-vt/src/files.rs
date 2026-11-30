//! The pane-file codec: turning a terminal's screens, modes and marks
//! into the text formats fux writes to a pane folder, and reading
//! them back. No filesystem I/O happens here, so the same formats travel over
//! disk files, memory, or a network stream.

use crate::grid::Row;
use crate::width::Joiner;
use crate::{
    BACKGROUND, Cell, Color, CursorShape, FOREGROUND, Mark, MarkKind, MouseMode, Own, SIZE_MAX, Screen, Style, Term,
    with_next,
};
use std::fmt::Write as _;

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
    let grid = match (alt, term.screen.alt) {
        (false, true) => &term.other,
        (true, false) => return None,
        _ => &term.screen.grid,
    };
    let top = if alt { 0 } else { term.tail.lines };
    let (screen, lines) = (text(grid), format!("{top}\n{}\n", goes_on(term, grid, !alt)));
    // (Behind the alternate screen, the main one's cursor is the one saved for it to come back to.)
    let at = if term.screen.alt && !alt { term.saved[0] } else { term.screen.cursor };
    let shown = if term.screen.cursor_shown { "shown" } else { "hidden" };
    let cursor = format!("{} {} {shown} {}\n", at.row, at.col, term.screen.cursor_shape.number());
    Some(Files { screen, styled: looks(grid, &term.own), lines, cursor })
}

/// What a pane's files say of the screen it shows: its rows (`screen.styled`, `cols` wide), its
/// cursor (`cursor`) and how input is to be sent to its program (`modes`). A reader's side of
/// `render` and `modes`.
#[derive(Default)]
pub struct Shown {
    /// The cells, with their looks.
    pub rows: Vec<Vec<Cell>>,
    /// Where the cursor is, if it is shown: on one of the rows, and inside `cols`.
    pub cursor: Option<(usize, usize)>,
    pub shape: CursorShape,
    pub modes: Modes,
}

impl Shown {
    pub fn read(styled: &str, cols: usize, cursor: &str, modes: &str) -> Shown {
        let rows: Vec<Vec<Cell>> = read_screen(styled, cols).grid.iter().map(|row| row.cells().to_vec()).collect();
        let mut words = cursor.split_whitespace();
        let mut place = || words.next().and_then(|n| n.parse::<usize>().ok());
        let (row, col) = (place(), place());
        let shown = words.next() == Some("shown");
        let cursor =
            row.filter(|row| shown && *row < rows.len()).map(|row| (row, col.unwrap_or(0).min(cols.saturating_sub(1))));
        let shape = words.next().and_then(|shape| CursorShape::of(shape.parse().ok()?)).unwrap_or_default();
        Shown { rows, cursor, shape, modes: Modes::parse(modes) }
    }

    pub fn cell_at(&self, row: usize, col: usize) -> Option<&Cell> {
        self.rows.get(row)?.get(col)
    }
}

/// The screen a `styled` text says, `cols` wide and of as many rows as it has lines: cells and looks.
pub(crate) fn read_screen(styled: &str, cols: usize) -> Screen {
    let mut term = Term::sized(cols, styled.lines().count(), false);
    for (row, line) in styled.lines().enumerate().take(SIZE_MAX) {
        // The rows are text and colours, as the holder writes them: anything else in a
        // file of someone's own making is shown as `?`.
        let mut text = String::with_capacity(line.len());
        let mut rest = line;
        while let Some(at) = rest.find(|c: char| c.is_control()) {
            let (before, after) = rest.split_at(at);
            let colour = after.strip_prefix("\x1b[").and_then(|sgr| {
                let end = sgr.find(|c: char| !(c.is_ascii_digit() || c == ';' || c == ':'))?;
                sgr.get(end..)?.starts_with('m').then_some(2 + end + 1)
            });
            text.push_str(before);
            text.push_str(colour.and_then(|length| after.get(..length)).unwrap_or("?"));
            let length = colour.or(after.chars().next().map(char::len_utf8)).unwrap_or(1);
            rest = after.get(length..).unwrap_or_default();
        }
        text.push_str(rest);
        term.feed(format!("\x1b[{};1H\x1b[m{text}", row + 1).as_bytes());
        term.feed(format!("\x1b[{};{}H\x1b[m\x1b[K", row + 1, term.screen.cols()).as_bytes());
    }
    if cols > 0 {
        let (cols, rows) = (term.screen.cols().saturating_sub(1), term.screen.rows());
        term.screen.grid.resize(cols, rows, Cell::blank(Style::default()));
    }
    term.screen
}

/// How input is to be sent to a program: what a pane's `modes` file says.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Modes {
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub paste: bool,
    /// The program asked to be told when its pane gains and loses the keys (mode 1004).
    pub focus: bool,
    /// The mouse reports the program asked for, and whether as SGR (1006).
    pub mouse: MouseMode,
    pub mouse_sgr: bool,
    /// The keyboard flags in force (the kitty protocol): what the program on the screen shown asked for.
    pub keys: u8,
}

impl Modes {
    /// The modes that are one word each, in the order they are written.
    fn switches(&mut self) -> [(&'static str, &mut bool); 5] {
        [
            ("appcursor", &mut self.app_cursor),
            ("keypad", &mut self.app_keypad),
            ("paste", &mut self.paste),
            ("focus", &mut self.focus),
            // (Which reports, `mouse1002`, and in what form are two things a program sets apart.)
            ("mousesgr", &mut self.mouse_sgr),
        ]
    }

    /// The modes `words` says (a reader's side of `modes`).
    pub fn parse(words: &str) -> Modes {
        let has = |mode: &str| words.split_whitespace().any(|m| m == mode);
        let mut modes = Modes::default();
        modes.switches().into_iter().for_each(|(name, on)| *on = has(name));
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
    let on = modes.switches().into_iter().filter(|s| *s.1).map(|s| s.0.to_string());
    on.chain(mouse).chain(keys).collect::<Vec<String>>().join(" ")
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

/// A row's `text` (`Row::text`): a wrapped row keeps its trailing spaces.
pub(crate) fn row_text(row: &[Cell], goes_on: bool, out: &mut String) {
    let blank = |cell: &Cell| cell.ch == '\0' || (cell.ch == ' ' && cell.more.first() == Some(&'\0'));
    let used = if goes_on { row.len() } else { row.iter().rposition(|cell| !blank(cell)).map_or(0, |last| last + 1) };
    out.extend(row.iter().take(used).flat_map(Cell::chars));
}

fn text(grid: &[Row]) -> String {
    let mut out = String::new();
    for (row, goes_on) in with_next(grid) {
        row_text(row.text(goes_on), goes_on, &mut out);
        out.push('\n');
    }
    out
}

/// A screen with colours: text and SGR codes only, each row on a line
/// that starts and ends in the default style. A colour the program set for a palette number
/// or for the two it draws with by default is told as what it set (direct colour), wherever
/// a cell has that number or that default: so with a background of its own every cell of
/// the screen has it, the blank ones too, and every row is as long as the screen is wide.
fn looks(grid: &[Row], own: &Own) -> String {
    let mut out = String::new();
    for (row, goes_on) in with_next(grid) {
        row_styled(row, goes_on, own, &mut out);
        out.push('\n');
    }
    out
}

/// A row with its looks, from the default style to the default style, and no line's end.
/// `own` are the colours the program set: a cell that has such a palette number or default
/// is told in that colour. The cell a wide character left empty at the row's end is told
/// too, if it has a look (it is no text: U+200B before it says so).
fn row_styled(line: &Row, goes_on: bool, own: &Own, out: &mut String) {
    let row = line.cells();
    let mut joiner = Joiner::default();
    let plain = Style::default();
    let own = |color: Color, default: Option<u16>| {
        let slot = match color {
            Color::Default => default,
            Color::Indexed(n) => Some(u16::from(n)),
            Color::Rgb(..) => None,
        };
        slot.and_then(|slot| own.get(&slot)).map_or(color, |[r, g, b]| Color::Rgb(*r, *g, *b))
    };
    // (A blank at a row's end is not told for a foreground of its own alone: it shows none.)
    let blank = Cell { style: Style { fg: own(Color::Default, Some(FOREGROUND)), ..plain }, ..Cell::blank(plain) };
    // (An underline with no colour of its own has the text's.)
    let look = |cell: &Cell| {
        let Style { fg, bg, ul, flags } = cell.style;
        let (fg, bg, ul) = (own(fg, Some(FOREGROUND)), own(bg, Some(BACKGROUND)), own(ul, None));
        Cell { style: Style { fg, bg, ul, flags }, ..*cell }
    };
    // (A row that goes on in the next keeps the blanks at its end, as in `plain`.)
    let gap = row.last().filter(|_| goes_on && line.gap());
    let used = match goes_on {
        true => row.len() - usize::from(gap.is_some()),
        false => row.iter().rposition(|c| look(c) != blank).map_or(0, |last| last + 1),
    };
    let gap = gap.filter(|cell| look(cell) != blank);
    let mut style = plain;
    for cell in row.iter().take(used).chain(gap).filter(|cell| cell.ch != '\0') {
        if look(cell).style != style {
            style = look(cell).style;
            style.sgr(out);
        }
        if gap.is_some_and(|gap| std::ptr::eq(gap, cell)) {
            out.push('\u{200b}');
        }
        // Two characters that would read back as one are kept apart by U+200B, which
        // takes no room and is no part of either.
        if joiner.joins(cell.ch) {
            out.push('\u{200b}');
            joiner = Joiner::default();
            joiner.joins(cell.ch);
        }
        cell.more.iter().take_while(|&&c| c != '\0').for_each(|&c| _ = joiner.joins(c));
        out.extend(cell.chars());
    }
    if style != plain {
        out.push_str("\x1b[m");
    }
}

/// The rows of a screen that go on from the row above (the text wrapped into them), as numbers
/// from 0: what its text cannot say. The main screen's first row may go on from history's last line.
fn goes_on(term: &Term, grid: &[Row], main: bool) -> String {
    let open = term.tail.open.is_some() && main;
    let rows = grid.iter().enumerate().filter(|(y, row)| row.continues() && (*y > 0 || open));
    rows.map(|(y, _)| y.to_string()).collect::<Vec<String>>().join(" ")
}
