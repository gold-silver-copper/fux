//! A screen's cells, row by row: each row as wide as the screen, and with what its line is
//! beyond its cells; and the rows that scroll.

use crate::width::width;
use crate::{Links, Style, UNDRAWN};
use alloc::{string::String, vec::Vec};
use core::ops::{Range, RangeInclusive};

/// The most bytes one character (a cluster) may have: what would make it longer is dropped.
pub(crate) const CLUSTER_MAX: usize = 128;
const _: () = assert!(CLUSTER_MAX <= u8::MAX as usize);
/// The most bytes a row keeps of its characters of more than one part: past it, a character
/// of more is kept as its first part alone. (Every place in it is a `u16`.)
const ROW_TEXT_MAX: usize = 4096;
const _: () = assert!(ROW_TEXT_MAX <= u16::MAX as usize);

#[cfg(not(test))]
const fn row_text_max() -> usize {
    ROW_TEXT_MAX
}

#[cfg(test)]
thread_local! {
    /// A test's own room of a row, at most `ROW_TEXT_MAX`.
    pub(crate) static ROW_ROOM: core::cell::Cell<usize> = const { core::cell::Cell::new(ROW_TEXT_MAX) };
}

#[cfg(test)]
fn row_text_max() -> usize {
    ROW_ROOM.get().min(ROW_TEXT_MAX)
}

/// Appends `c` to `old` inside stack buffer `buf`, returning `None` if the cluster would exceed `CLUSTER_MAX`.
pub(crate) fn append_char<'a>(buf: &'a mut [u8; CLUSTER_MAX + 4], old: &str, c: char) -> Option<&'a str> {
    let len = old.len() + c.len_utf8();
    let (head, tail) = buf.split_at_mut_checked(old.len()).filter(|_| len <= CLUSTER_MAX)?;
    head.copy_from_slice(old.as_bytes());
    c.encode_utf8(tail);
    core::str::from_utf8(buf.get(..len)?).ok()
}

/// A cell's text: one character, as its UTF-8 (zeros after it), or more (a cluster), kept in its
/// row's text: where it starts there (a `u16`'s bytes, so that a cell has room for its link), and
/// how many bytes it has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Text {
    Char([u8; 4]),
    Cluster([u8; 2], u8),
}

/// Where a cluster starts in its row's text.
fn start(at: [u8; 2]) -> usize {
    usize::from(u16::from_ne_bytes(at))
}

impl Text {
    fn char(c: char) -> Text {
        let mut bytes = [0; 4];
        c.encode_utf8(&mut bytes);
        Text::Char(bytes)
    }
}

/// What a cell holds: a character one column wide, the first column of one two wide, the second
/// column of that (no text), or a gap (a blank left empty because a wide character wrapped past it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Glyph {
    Narrow(Text),
    Wide(Text),
    WideTail,
    Gap,
}

/// One character cell: what it holds, its looks, and the link (OSC 8) it is part of: its place in its
/// terminal's `Links` and one (0: none; a reader has its target, `CellRef::link`). (Two cells with the same
/// cluster at different places in their rows' text are not equal: cells are compared to blanks.)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Cell {
    glyph: Glyph,
    pub style: Style,
    pub link: u16,
}

const _: () = assert!(size_of::<Cell>() <= 24);

impl Cell {
    /// An undrawn blank in the default style: what every unwritten trailing column of a `Row` implicitly holds.
    pub(crate) const DEFAULT: Cell = Cell {
        glyph: Glyph::Narrow(Text::Char([b' ', 0, 0, 0])),
        style: Style { flags: UNDRAWN, ..Style::DEFAULT },
        link: 0,
    };

    /// A blank in `style`'s background, never drawn (`UNDRAWN`).
    pub fn blank(style: Style) -> Cell {
        Cell { style: Style { bg: style.bg, ..Cell::DEFAULT.style }, ..Cell::DEFAULT }
    }

    /// The same, drawn.
    pub fn drawn(self) -> Cell {
        Cell { style: Style { flags: self.style.flags & !UNDRAWN, ..self.style }, ..self }
    }

    /// A space in `style`, of no link.
    pub fn space(style: Style) -> Cell {
        Cell::narrow(' ', (style, 0))
    }

    /// The character `c`, one column wide, in `style` and link `link`.
    pub fn narrow(c: char, (style, link): (Style, u16)) -> Cell {
        Cell { glyph: Glyph::Narrow(Text::char(c)), style, link }
    }

    /// It is protected from a selective erase (DECSCA 1, or SPA).
    pub fn is_protected(&self) -> bool {
        self.style.protects()
    }

    /// The same, in `style`.
    pub fn with_style(self, style: Style) -> Cell {
        Cell { style, ..self }
    }

    /// The second column of a wide character.
    pub fn is_tail(&self) -> bool {
        self.glyph == Glyph::WideTail
    }

    /// Its text is none (the second column of a wide character), a gap, or a space.
    pub fn is_space(&self) -> bool {
        matches!(self.glyph, Glyph::WideTail | Glyph::Gap | Glyph::Narrow(Text::Char([b' ', 0, 0, 0])))
    }

    /// It is a gap left at a row's end when a wide character wrapped past it.
    pub fn is_gap(&self) -> bool {
        self.glyph == Glyph::Gap
    }

    /// Turns a gap into an ordinary space cell, keeping its style and link.
    pub(crate) fn un_gap(&mut self) {
        if self.glyph == Glyph::Gap {
            self.glyph = Glyph::Narrow(Text::Char([b' ', 0, 0, 0]));
        }
    }

    /// Its text is in its row's (a cluster).
    pub fn is_cluster(&self) -> bool {
        matches!(self.glyph, Glyph::Narrow(Text::Cluster(..)) | Glyph::Wide(Text::Cluster(..)))
    }

    /// The first column of a wide character.
    pub fn is_wide(&self) -> bool {
        matches!(self.glyph, Glyph::Wide(_))
    }

    fn text_mut(&mut self) -> Option<&mut Text> {
        match &mut self.glyph {
            Glyph::Narrow(text) | Glyph::Wide(text) => Some(text),
            Glyph::WideTail | Glyph::Gap => None,
        }
    }

    /// Its text, a cluster's being in `text` (its row's).
    pub fn str<'a>(&'a self, text: &'a str) -> &'a str {
        let bytes = match &self.glyph {
            Glyph::Narrow(Text::Char(bytes)) | Glyph::Wide(Text::Char(bytes)) => {
                bytes.get(..bytes.iter().position(|byte| *byte == 0).unwrap_or(4))
            }
            Glyph::Narrow(Text::Cluster(at, len)) | Glyph::Wide(Text::Cluster(at, len)) => {
                return text.get(start(*at)..start(*at) + usize::from(*len)).unwrap_or_default();
            }
            Glyph::Gap => return " ",
            Glyph::WideTail => None,
        };
        bytes.and_then(|bytes| core::str::from_utf8(bytes).ok()).unwrap_or_default()
    }
}

/// A cell as a reader has it: its text (none in the second column of a wide character), the columns its
/// character takes, its looks, and its link's target (OSC 8). A standalone row (`Row::cell`,
/// `Out::rows`) has no target table and reports no links.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CellRef<'a> {
    pub text: &'a str,
    pub width: Width,
    pub style: Style,
    pub link: Option<&'a str>,
}

/// How many columns a cell's character takes: one, two (this cell and the next), or none of
/// its own (it is the second column of a wide one).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Width {
    One,
    Two,
    Tail,
}

/// A row: its written prefix of cells (`cells.len() <= cols`, with unwritten trailing columns
/// implicitly `Cell::DEFAULT`), the cluster text for multi-codepoint cells, its logical width
/// `cols`, and whether it continues the line from the row above.
#[derive(Clone, Debug, Default)]
pub struct Row {
    cells: Vec<Cell>,
    text: String,
    cols: u16,
    continues: bool,
}

const _: () = assert!(size_of::<Row>() <= 56);

impl Row {
    /// The row made `cols` wide, padded with `fill`; `gap`, its last cell is a gap.
    pub(crate) fn end(mut self, cols: usize, fill: Cell, continues: bool, gap: bool) -> Row {
        (self.cols, self.continues) = (u16::try_from(cols).unwrap_or(u16::MAX), continues);
        if gap || fill != Cell::DEFAULT {
            self.cells.resize(cols, fill);
            if let Some(last) = self.cells.last_mut().filter(|_| gap) {
                last.glyph = Glyph::Gap;
            }
        } else {
            self.cells.truncate(cols);
            self.trim();
        }
        self
    }

    pub(crate) fn len(&self) -> usize {
        usize::from(self.cols)
    }
    pub(crate) fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// Raw cell at `col`, returning `Cell::DEFAULT` for unwritten trailing columns within width.
    pub(crate) fn raw(&self, col: usize) -> Option<Cell> {
        (col < self.len()).then(|| self.cells.get(col).copied().unwrap_or(Cell::DEFAULT))
    }

    fn slice_mut(&mut self, range: Range<usize>) -> Option<&mut [Cell]> {
        let end = range.end.min(self.len());
        if range.start >= end {
            return None;
        }
        if end > self.cells.len() {
            self.cells.resize(end, Cell::DEFAULT);
        }
        self.cells.get_mut(range.start..end)
    }

    fn trim(&mut self) {
        while self.cells.last() == Some(&Cell::DEFAULT) {
            self.cells.pop();
        }
    }

    /// The text of `cell`, one of its cells.
    pub(crate) fn str<'a>(&'a self, cell: &'a Cell) -> &'a str {
        cell.str(&self.text)
    }

    /// Adds the text of `cells`, cells of its own, to `out`.
    pub(crate) fn push_text(&self, cells: &[Cell], out: &mut String) {
        out.reserve(cells.len());
        for cell in cells {
            match cell.glyph {
                Glyph::Narrow(Text::Char([byte @ 1..0x80, ..])) => out.push(char::from(byte)),
                _ => out.push_str(self.str(cell)),
            }
        }
    }

    /// The cell at `col`, if the row has that column (with no link: `CellRef`).
    pub fn cell(&self, col: usize) -> Option<CellRef<'_>> {
        self.linked(col, None)
    }

    /// The cell at `col`, with its link's target as `links` has it.
    pub(crate) fn linked<'a>(&'a self, col: usize, links: Option<&'a Links>) -> Option<CellRef<'a>> {
        if col >= self.len() {
            return None;
        }
        let cell = self.cells.get(col).unwrap_or(&Cell::DEFAULT);
        let width = match cell.glyph {
            Glyph::Narrow(_) | Glyph::Gap => Width::One,
            Glyph::Wide(_) => Width::Two,
            Glyph::WideTail => Width::Tail,
        };
        Some(CellRef {
            text: self.str(cell),
            width,
            style: cell.style.visual(),
            link: links.and_then(|links| links.get(cell.link)),
        })
    }

    /// The row's cells, from its first column (with no link: `CellRef`).
    pub fn iter(&self) -> impl Iterator<Item = CellRef<'_>> {
        (0..self.len()).filter_map(|col| self.cell(col))
    }

    /// Cell `col` taken out: if it has a cluster, that is put in `text` (which it then reads from).
    pub(crate) fn take(&self, col: usize, text: &mut String) -> Option<Cell> {
        let was = self.raw(col)?;
        let mut cell = was;
        if let Some(Text::Cluster(at, _)) = cell.text_mut() {
            text.clear();
            text.push_str(self.str(&was));
            *at = [0; 2];
        }
        Some(cell)
    }

    /// Whether its line goes on from the row above it (it was wrapped into).
    pub fn continues(&self) -> bool {
        self.continues
    }

    /// Whether its last cell is a gap: a blank that is no text of its line, as a wide character
    /// had no room there and went to the next row.
    pub fn gap(&self) -> bool {
        self.len().checked_sub(1).and_then(|last| self.cells.get(last)).is_some_and(Cell::is_gap)
    }

    /// Total UTF-8 bytes of the first `upto` text columns (counting implicit trailing spaces).
    pub(crate) fn text_bytes(&self, upto: usize) -> usize {
        let end = upto.min(self.len() - usize::from(self.gap()));
        let stored = end.min(self.cells.len());
        self.cells.get(..stored).unwrap_or_default().iter().map(|cell| self.str(cell).len()).sum::<usize>()
            + end.saturating_sub(stored)
    }

    /// Writes `blank` over `cells`. Its first cell written over, the row goes on from none.
    pub(crate) fn fill(&mut self, cells: Range<usize>, blank: Cell) {
        let end = cells.end.min(self.len());
        if cells.start >= end {
            return;
        }
        self.continues &= cells.start > 0;
        if blank == Cell::DEFAULT && end >= self.cells.len() {
            self.cells.truncate(cells.start);
        } else if let Some(over) = self.slice_mut(cells.start..end) {
            over.fill(blank);
        }
        if cells.start == 0 && end >= self.len() {
            self.text.clear();
        }
    }

    /// Where in its text a cluster of `len` bytes would go as the text of cell `col` (in place
    /// of that cell's cluster, if that ends the text), if it has room there.
    fn room(&self, col: usize, len: usize) -> Option<u16> {
        let at = match self.cells.get(col).map(|cell| cell.glyph) {
            Some(Glyph::Narrow(Text::Cluster(at, old)) | Glyph::Wide(Text::Cluster(at, old)))
                if start(at) + usize::from(old) == self.text.len() =>
            {
                start(at)
            }
            _ => self.text.len(),
        };
        u16::try_from(at).ok().filter(|_| at + len <= row_text_max())
    }

    /// What it would keep of the character `text`, `wide` or not, once the cells `gone` lose
    /// their text (those it is put over, and in insert mode those pushed off the row's end):
    /// all of it, or (no room) its first character, at that one's width. It is decided before
    /// anything moves, so that what moves follows what is kept.
    pub(crate) fn kept<'t>(&self, text: &'t str, wide: bool, gone: impl Fn(usize) -> bool) -> (&'t str, bool) {
        let first = text.char_indices().nth(1).map_or(text, |(end, _)| text.get(..end).unwrap_or(text));
        let live = self.cells.iter().enumerate().filter(|(col, _)| !gone(*col));
        let live = live.map(|(_, cell)| match cell.glyph {
            Glyph::Narrow(Text::Cluster(_, len)) | Glyph::Wide(Text::Cluster(_, len)) => usize::from(len),
            _ => 0,
        });
        // (What the row's text has room for after all it has, dead text too, fits: no cell is looked at.)
        let fits = |live: usize| live + text.len() <= row_text_max();
        match first.len() == text.len() || text.len() <= CLUSTER_MAX && (fits(self.text.len()) || fits(live.sum())) {
            true => (text, wide),
            false => (first, width(first) == 2),
        }
    }

    /// Keeps the character `text` as the text of cell `col` (in place of what that has): one
    /// character in the cell, more in the row's text; or nothing, if the row has no room for it.
    fn keep(&mut self, col: usize, text: &str) -> Option<Text> {
        let mut chars = text.chars();
        let first = chars.next().unwrap_or(' ');
        if chars.next().is_none() {
            return Some(Text::char(first));
        }
        let len = u8::try_from(text.len()).ok().filter(|len| usize::from(*len) <= CLUSTER_MAX)?;
        let at = self.room(col, text.len()).or_else(|| {
            self.compact(col);
            self.room(col, text.len())
        })?;
        self.text.truncate(usize::from(at));
        self.text.push_str(text);
        Some(Text::Cluster(at.to_ne_bytes(), len))
    }

    /// Keeps only the text that a cell has, that of cell `last` at its end.
    fn compact(&mut self, last: usize) {
        let mut text = String::with_capacity(self.text.len());
        let others = (0..self.cells.len()).filter(|col| *col != last);
        for col in others.chain([last]) {
            if let Some(Text::Cluster(at, len)) = self.cells.get_mut(col).and_then(Cell::text_mut)
                && let Ok(to) = u16::try_from(text.len())
            {
                let from = start(core::mem::replace(at, to.to_ne_bytes()));
                text.push_str(self.text.get(from..from + usize::from(*len)).unwrap_or_default());
            }
        }
        self.text = text;
    }

    /// Writes the character `text` in `style` and link `link` at `col`, and its second column after it if it is
    /// `wide`: false, and nothing changed, if it has no room for that or for its text (`kept`
    /// says what has).
    pub(crate) fn put(&mut self, col: usize, text: &str, wide: bool, (style, link): (Style, u16)) -> bool {
        let end = col + 1 + usize::from(wide);
        if end > self.len() {
            return false;
        }
        let Some(text) = self.keep(col, text) else { return false };
        let Some(cells) = self.slice_mut(col..end) else { return false };
        cells.fill(Cell { glyph: Glyph::WideTail, style, link });
        if let Some(lead) = cells.first_mut() {
            lead.glyph = if wide { Glyph::Wide(text) } else { Glyph::Narrow(text) };
        }
        true
    }

    /// Writes printable ASCII `bytes` in `style` and `link` starting at `col` if they fit within row width.
    pub(crate) fn put_ascii(&mut self, col: usize, bytes: &[u8], (style, link): (Style, u16)) {
        if col + bytes.len() > self.len() {
            return;
        }
        let make = |byte: &u8| Cell { glyph: Glyph::Narrow(Text::Char([*byte, 0, 0, 0])), style, link };
        if col >= self.cells.len() {
            if col > self.cells.len() {
                self.cells.resize(col, Cell::DEFAULT);
            }
            self.cells.extend(bytes.iter().map(make));
            return;
        }
        let over = (self.cells.len() - col).min(bytes.len());
        let (head, tail) = bytes.split_at(over);
        if let Some(cells) = self.cells.get_mut(col..col + over) {
            for (cell, byte) in cells.iter_mut().zip(head) {
                *cell = make(byte);
            }
        }
        self.cells.extend(tail.iter().map(make));
    }

    /// Writes a single pre-encoded UTF-8 character (`bytes`) at `col` without re-decoding or cluster table work.
    pub(crate) fn put_char(&mut self, col: usize, bytes: [u8; 4], wide: bool, (style, link): (Style, u16)) {
        let end = col + 1 + usize::from(wide);
        if end > self.len() {
            return;
        }
        let lead = Cell {
            glyph: if wide { Glyph::Wide(Text::Char(bytes)) } else { Glyph::Narrow(Text::Char(bytes)) },
            style,
            link,
        };
        if col >= self.cells.len() {
            if col > self.cells.len() {
                self.cells.resize(col, Cell::DEFAULT);
            }
            self.cells.push(lead);
            if wide {
                self.cells.push(Cell { glyph: Glyph::WideTail, style, link });
            }
        } else if let Some(cells) = self.slice_mut(col..end) {
            if let Some(first) = cells.first_mut() {
                *first = lead;
            }
            if wide && let Some(second) = cells.get_mut(1) {
                *second = Cell { glyph: Glyph::WideTail, style, link };
            }
        }
    }

    /// Clears link ids on all stored cells in this row.
    pub(crate) fn clear_links(&mut self) {
        self.cells.iter_mut().for_each(|cell| cell.link = 0);
    }

    /// Puts `cell` of row `from` after its cells, with what it has room for of its text (`kept`),
    /// and says by how many bytes its text grew (less than none: the row's room cut it): the
    /// second column of a wide character is a blank, of no link, if the first came out narrow.
    pub(crate) fn push(&mut self, cell: &Cell, from: &Row) -> isize {
        let (col, text) = (self.cells.len(), from.str(cell));
        let new = match cell.glyph {
            Glyph::WideTail if self.cells.last().is_some_and(Cell::is_wide) => *cell,
            Glyph::WideTail | Glyph::Gap => Cell::space(cell.style),
            _ => {
                let (kept, wide) = self.kept(text, cell.is_wide(), |_| false);
                let kept = self.keep(col, kept).unwrap_or(Text::char(' '));
                Cell { glyph: if wide { Glyph::Wide(kept) } else { Glyph::Narrow(kept) }, ..*cell }
            }
        };
        let grew = self.str(&new).len().cast_signed() - text.len().cast_signed();
        self.cells.push(new);
        grew
    }

    /// Writes `cell` at `col`, its text being `text` (a blank of its looks if the row has no room for that).
    fn set(&mut self, col: usize, cell: Cell, text: &str) {
        let glyph = match cell.glyph {
            Glyph::WideTail => Some(Glyph::WideTail),
            Glyph::Gap => Some(Glyph::Narrow(Text::char(' '))),
            Glyph::Narrow(_) => self.keep(col, text).map(Glyph::Narrow),
            Glyph::Wide(_) => self.keep(col, text).map(Glyph::Wide),
        };
        if let Some([at]) = self.slice_mut(col..col + 1) {
            *at = glyph.map_or(Cell::space(cell.style), |glyph| Cell { glyph, ..cell });
        }
    }

    /// Repairs it after cells moved: half of a wide character becomes a blank of its looks (no link).
    fn tidy(&mut self) {
        let mut lead = false;
        for i in 0..self.cells.len() {
            let next_is_half = self.cells.get(i + 1).is_some_and(Cell::is_tail);
            let Some(cell) = self.cells.get_mut(i) else { return };
            let wide = cell.is_wide();
            if (cell.is_tail() && !lead) || (wide && !next_is_half) {
                *cell = Cell::space(cell.style);
            }
            lead = wide && next_is_half;
        }
    }
}

/// The rows of a screen, every one `cols` cells, stored as a circular buffer (`head` is row 0) so
/// full-screen scrolls rotate in O(1) without moving memory.
#[derive(Clone, Default)]
pub(crate) struct Grid {
    cols: usize,
    rows: Vec<Row>,
    head: usize,
}

impl Grid {
    /// `rows` made a grid of `height` rows, `cols` wide (as `resize` makes it).
    pub fn new(cols: usize, rows: Vec<Row>, height: usize, cell: Cell) -> Grid {
        let mut grid = Grid { cols, rows, head: 0 };
        grid.resize(cols, height, cell);
        grid
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    fn idx(&self, row: usize) -> Option<usize> {
        let len = self.rows.len();
        (row < len).then(|| {
            let i = self.head + row;
            if i >= len { i - len } else { i }
        })
    }

    pub fn get(&self, row: usize) -> Option<&Row> {
        self.rows.get(self.idx(row)?)
    }

    pub fn first(&self) -> Option<&Row> {
        self.get(0)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Row> + Clone {
        let (low, high) = self.rows.split_at(self.head);
        high.iter().chain(low.iter())
    }

    fn get_mut(&mut self, row: usize) -> Option<&mut Row> {
        let i = self.idx(row)?;
        self.rows.get_mut(i)
    }

    fn flatten(&mut self) {
        if self.head != 0 {
            self.rows.rotate_left(self.head);
            self.head = 0;
        }
    }

    /// Makes it `cols` wide and `height` rows: a row is cut (a wide character cut in two
    /// leaves a blank) or padded with `cell`, and rows of `cell` come in below.
    pub fn resize(&mut self, cols: usize, height: usize, cell: Cell) {
        self.flatten();
        self.rows.resize_with(height, || Row::default().end(cols, cell, false, false));
        for row in &mut self.rows {
            if let Some(lead) = cols.checked_sub(1).and_then(|lead| row.cells.get(lead).copied())
                && row.cells.get(cols).is_some_and(Cell::is_tail)
            {
                row.fill(cols - 1..cols, Cell::blank(lead.style));
            }
            if cols > row.len() && cell != Cell::DEFAULT {
                row.cells.resize(row.len(), Cell::DEFAULT);
                row.cells.resize(cols, cell);
            } else {
                row.cells.truncate(cols);
            }
            row.cols = u16::try_from(cols).unwrap_or(u16::MAX);
        }
        self.cols = cols;
    }

    /// Writes `blank` over `cells` of row `row` (`Row::fill`).
    pub fn fill(&mut self, row: usize, cells: Range<usize>, blank: Cell) {
        if let Some(row) = self.get_mut(row) {
            row.fill(cells, blank);
        }
    }

    /// `f` on each of cells `cells` of row `row`; then half of a wide character left is a blank, and a gap there is
    /// none. Whether the row goes on from the one above stays as it was.
    pub fn each(&mut self, row: usize, cells: Range<usize>, mut f: impl FnMut(&mut Cell)) {
        if let Some(row) = self.get_mut(row)
            && let Some(slice) = row.slice_mut(cells)
        {
            slice.iter_mut().for_each(|cell| {
                cell.un_gap();
                f(cell);
            });
            row.tidy();
            row.trim();
        }
    }

    /// `f` on the looks of each of cells `cells` of row `row`, its text as it was: a gap given more than a blank's
    /// is a gap no more, as one would not be left so (`Term::place`).
    pub fn restyle(&mut self, row: usize, cells: Range<usize>, mut f: impl FnMut(&mut Style)) {
        if let Some(row) = self.get_mut(row)
            && let Some(slice) = row.slice_mut(cells)
        {
            slice.iter_mut().for_each(|cell| {
                f(&mut cell.style);
                if cell.is_gap() && cell.style.visual() != Cell::blank(cell.style).style.visual() {
                    cell.un_gap();
                }
            });
            row.trim();
        }
    }

    /// Copies the cells of rows `rows` and columns `cols` to those from `to` on (DECCRA), as far as `end` (the last
    /// row and column it may write), with their text, looks, protection and links, drawn (xterm's, screen.c:2872):
    /// all those that fit taken first, so that a copy over itself copies what was there. Half of a wide character cut
    /// at the copy's edge is a blank of its looks, as is the other half of one written over (`Grid::each`).
    pub fn copy(
        &mut self,
        rows: RangeInclusive<usize>,
        cols: RangeInclusive<usize>,
        to: (usize, usize),
        end: (usize, usize),
    ) {
        let room = |range: RangeInclusive<usize>, to: usize, end: usize| {
            let n = (range.end() + 1).saturating_sub(*range.start()).min((end + 1).saturating_sub(to));
            *range.start()..range.start() + n
        };
        let (rows, cols) = (room(rows, to.0, end.0), room(cols, to.1, end.1));
        let (mut text, mut taken) = (String::new(), Vec::new());
        for y in rows.clone() {
            let Some(row) = self.get(y) else { continue };
            for x in cols.clone() {
                let Some(cell) = row.raw(x) else { continue };
                let cut = (x == cols.start && cell.is_tail()) || (x + 1 == cols.end && cell.is_wide());
                let cell = if cut { Cell::space(cell.style) } else { cell }.drawn();
                let at = text.len();
                text.push_str(row.str(&cell));
                taken.push((cell, at..text.len()));
            }
        }
        for (i, (cell, at)) in taken.into_iter().enumerate() {
            let (y, x) = (to.0 + i / cols.len(), to.1 + i % cols.len());
            if let Some(row) = self.get_mut(y) {
                row.set(x, cell, text.get(at).unwrap_or_default());
            }
        }
        for y in to.0..to.0 + rows.len() {
            self.each(y, to.1..to.1 + cols.len(), |_| {});
        }
    }

    /// Writes a character at `col` of row `row` (`Row::put`): false if it has no room there.
    pub fn put(&mut self, row: usize, col: usize, text: &str, wide: bool, pen: (Style, u16)) -> bool {
        self.get_mut(row).is_some_and(|row| row.put(col, text, wide, pen))
    }

    /// Writes a single pre-encoded UTF-8 character at `(row, col)` (`Row::put_char`).
    pub fn put_char(&mut self, row: usize, col: usize, bytes: [u8; 4], wide: bool, pen: (Style, u16)) {
        if let Some(row) = self.get_mut(row) {
            row.put_char(col, bytes, wide, pen);
        }
    }

    /// Writes the printable ASCII `bytes` in `style` and link `link` from `col` of row `row` on, one character a
    /// cell (`Row::put` of each), if they fit there.
    pub fn put_ascii(&mut self, row: usize, col: usize, bytes: &[u8], pen: (Style, u16)) {
        if let Some(row) = self.get_mut(row) {
            row.put_ascii(col, bytes, pen);
        }
    }

    pub fn set_continues(&mut self, row: usize, continues: bool) {
        if let Some(row) = self.get_mut(row) {
            row.continues = continues;
        }
    }

    /// The last cell of row `row` is a gap.
    pub fn set_gap(&mut self, row: usize) {
        if let Some(row) = self.get_mut(row)
            && let Some(last) = row.len().checked_sub(1)
            && let Some([cell]) = row.slice_mut(last..last + 1)
        {
            cell.glyph = Glyph::Gap;
        }
    }

    /// The cells of row `row` in `cols` go `n` columns on, `blank` coming in at `cols.start` (`on`),
    /// or back over the `n` at `cols.start`, `blank` coming in at `cols.end`. What moved is no gap,
    /// and half a wide character left is a blank.
    pub fn shift(&mut self, row: usize, cols: Range<usize>, n: usize, on: bool, blank: Cell) {
        if let Some(row) = self.get_mut(row)
            && let Some(rest) = row.slice_mut(cols)
        {
            let n = n.min(rest.len());
            let keep = rest.len() - n;
            rest.rotate_left(if on { keep } else { n });
            rest.get_mut(if on { 0..n } else { keep..keep + n }).into_iter().for_each(|gone| gone.fill(blank));
            rest.iter_mut().for_each(Cell::un_gap);
            row.tidy();
            row.trim();
        }
    }

    /// Moves columns `cols` of rows `rows` up by `n` (`up`) or down, filling the vacated cells with `blank`.
    pub fn scroll_cols(&mut self, rows: RangeInclusive<usize>, cols: Range<usize>, n: usize, up: bool, blank: Cell) {
        let (top, bottom) = (*rows.start(), *rows.end());
        if n == 0 || top > bottom || bottom >= self.rows.len() || cols.start >= cols.end || cols.end > self.cols {
            return;
        }
        let n = n.min(bottom - top + 1);
        let clear = if up {
            (top..bottom + 1 - n).for_each(|dst| self.copy_cols(dst + n, dst, cols.clone(), blank));
            bottom + 1 - n..=bottom
        } else {
            (top + n..=bottom).rev().for_each(|dst| self.copy_cols(dst - n, dst, cols.clone(), blank));
            top..=top + n - 1
        };
        clear.for_each(|dst| self.fill(dst, cols.clone(), blank));
    }

    /// Copies columns `cols` of row `from` onto row `to` (`from != to`), repairing any wide character
    /// cut at either edge and rebasing cluster text into `to`'s own store before compaction can run.
    fn copy_cols(&mut self, from: usize, to: usize, cols: Range<usize>, blank: Cell) {
        let (Some(from), Some(to)) = (self.idx(from), self.idx(to)) else { return };
        let (source, row) = match self.rows.split_at_mut(from.max(to)) {
            (low, high) if from < to => (low.get(from), high.first_mut()),
            (low, high) => (high.first(), low.get_mut(to)),
        };
        let (Some(source), Some(row)) = (source, row) else { return };
        let Some(into) = row.slice_mut(cols.clone()) else { return };
        for (i, dst) in into.iter_mut().enumerate() {
            *dst = source.cells.get(cols.start + i).copied().unwrap_or(Cell::DEFAULT);
            dst.un_gap();
        }
        if let Some(first) = into.first_mut().filter(|cell| cell.is_tail()) {
            *first = Cell::blank(blank.style);
        }
        if let Some(last) = into.last_mut().filter(|cell| cell.is_wide()) {
            *last = Cell::blank(blank.style);
        }
        if !source.text.is_empty() {
            // Scrub foreign cluster offsets before `put` can compact `row.text`.
            into.iter_mut().filter(|c| c.is_cluster()).for_each(|c| *c = Cell::blank(blank.style));
            for x in cols.clone() {
                let Some(&cell) = source.cells.get(x).filter(|cell| cell.is_cluster()) else { continue };
                let wide = cell.is_wide();
                if wide && x + 1 >= cols.end {
                    continue;
                }
                let (kept, kept_wide) = row.kept(source.str(&cell), wide, |c| c == x || (wide && c == x + 1));
                if !row.put(x, kept, kept_wide, (cell.style, cell.link)) {
                    row.fill(x..x + 1 + usize::from(wide), blank);
                } else if wide && !kept_wide {
                    row.fill(x + 1..x + 2, blank);
                }
            }
        }
        row.continues &= cols.start > 0;
        row.trim();
    }

    /// Moves the rows `rows` up by `n` (`up`), those at the top coming in at the bottom, or down.
    pub fn rotate(&mut self, rows: RangeInclusive<usize>, n: usize, up: bool) {
        let len = self.rows.len();
        if *rows.start() == 0 && *rows.end() + 1 == len && len > 0 {
            let n = n % len;
            self.head = if up { (self.head + n) % len } else { (self.head + len - n) % len };
            return;
        }
        self.flatten();
        if let Some(rows) = self.rows.get_mut(rows) {
            let n = n.min(rows.len());
            if up { rows.rotate_left(n) } else { rows.rotate_right(n) }
        }
    }
}

/// A margin pair (DECSTBM or DECSLRM): its first and last indices, from 0. A region set is two
/// at least and on the screen (`first < last < len`), else the whole screen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Margins(usize, usize);

impl Margins {
    pub(crate) fn full(rows: usize) -> Margins {
        Margins(0, rows.saturating_sub(1))
    }

    pub(crate) fn new(top: usize, bottom: usize, rows: usize) -> Option<Margins> {
        (top < bottom && bottom < rows).then_some(Margins(top, bottom))
    }

    pub(crate) fn get(self) -> (usize, usize) {
        (self.0, self.1)
    }
}
