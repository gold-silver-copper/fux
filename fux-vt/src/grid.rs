//! A screen's cells, row by row: each row as wide as the screen, and with what its line is
//! beyond its cells; and the rows that scroll.

use crate::Style;
use crate::width::width;
use std::ops::{Deref, Range, RangeInclusive};

/// The most bytes one character (a cluster) may have: what would make it longer is dropped.
pub(crate) const CLUSTER_MAX: usize = 128;
/// The most bytes a row keeps of its characters of more than one part: past it, a character
/// of more is kept as its first part alone.
const ROW_TEXT_MAX: usize = 4096;

/// A cell's text: one character, as its UTF-8 (zeros after it), or more (a cluster), kept in its
/// row's text: where it starts there, and how many bytes it has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Text {
    Char([u8; 4]),
    Cluster(u16, u8),
}

impl Text {
    fn char(c: char) -> Text {
        let mut bytes = [0; 4];
        c.encode_utf8(&mut bytes);
        Text::Char(bytes)
    }
}

/// The character `Text::char` wrote (read without asking whether it is UTF-8 again).
fn decode([lead, b, c, d]: [u8; 4]) -> char {
    let more = |byte: u8| u32::from(byte & 0x3f);
    let code = match lead {
        0..0x80 => u32::from(lead),
        0xc0..0xe0 => u32::from(lead & 0x1f) << 6 | more(b),
        0xe0..0xf0 => u32::from(lead & 0xf) << 12 | more(b) << 6 | more(c),
        _ => u32::from(lead & 7) << 18 | more(b) << 12 | more(c) << 6 | more(d),
    };
    char::from_u32(code).unwrap_or('\u{fffd}')
}

/// What a cell holds: a character one column wide, the first column of one two wide, or the
/// second column of that (which has no text). So a character's width is never other than its text's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Glyph {
    Narrow(Text),
    Wide(Text),
    WideTail,
}

/// One character cell: what it holds, and its looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Cell {
    glyph: Glyph,
    pub style: Style,
}

const _: () = assert!(size_of::<Cell>() <= 24);

impl Cell {
    pub fn blank(style: Style) -> Cell {
        Cell { glyph: Glyph::Narrow(Text::char(' ')), style: Style { bg: style.bg, ..Style::default() } }
    }

    /// The same, in `style`.
    pub fn with_style(self, style: Style) -> Cell {
        Cell { style, ..self }
    }

    /// The second column of a wide character.
    pub fn is_tail(&self) -> bool {
        self.glyph == Glyph::WideTail
    }

    /// Its text is none (the second column of a wide character) or a space.
    pub fn is_space(&self) -> bool {
        matches!(self.glyph, Glyph::WideTail | Glyph::Narrow(Text::Char([b' ', 0, 0, 0])))
    }

    /// The first column of a wide character.
    pub fn is_wide(&self) -> bool {
        matches!(self.glyph, Glyph::Wide(_))
    }

    /// Where its cluster starts in its row's text, if it has one.
    fn text_at(&self) -> Option<usize> {
        match self.glyph {
            Glyph::Narrow(Text::Cluster(at, _)) | Glyph::Wide(Text::Cluster(at, _)) => Some(usize::from(at)),
            _ => None,
        }
    }

    fn text_mut(&mut self) -> Option<&mut Text> {
        match &mut self.glyph {
            Glyph::Narrow(text) | Glyph::Wide(text) => Some(text),
            Glyph::WideTail => None,
        }
    }

    /// Its text, a cluster's being in `text` (its row's).
    pub fn str<'a>(&'a self, text: &'a str) -> &'a str {
        let bytes = match &self.glyph {
            Glyph::Narrow(Text::Char(bytes)) | Glyph::Wide(Text::Char(bytes)) => {
                bytes.get(..bytes.iter().position(|byte| *byte == 0).unwrap_or(4))
            }
            Glyph::Narrow(Text::Cluster(at, len)) | Glyph::Wide(Text::Cluster(at, len)) => {
                return text.get(usize::from(*at)..usize::from(*at) + usize::from(*len)).unwrap_or_default();
            }
            Glyph::WideTail => None,
        };
        bytes.and_then(|bytes| std::str::from_utf8(bytes).ok()).unwrap_or_default()
    }
}

/// A cell as a reader has it: its text (none in the second column of a wide character), the
/// columns its character takes, and its looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CellRef<'a> {
    pub text: &'a str,
    pub width: Width,
    pub style: Style,
}

/// How many columns a cell's character takes: one, two (this cell and the next), or none of
/// its own (it is the second column of a wide one).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Width {
    One,
    Two,
    Tail,
}

/// A row: its cells and the text of those that hold more than one character, whether it goes
/// on from the row above (the text wrapped into it), and which of its cells are gaps (no text:
/// a wide character had no room in the row's last cell and went to the next row whole). A gap
/// counts while it is the last cell; one left inside by a wider screen counts again if the
/// screen is made as narrow as it was. The text only grows, and what no cell has is dropped
/// when it would be over `ROW_TEXT_MAX`, or the row is written over whole.
#[derive(Clone, Debug, Default)]
pub(crate) struct Row {
    cells: Vec<Cell>,
    text: String,
    continues: bool,
    gaps: Vec<usize>,
}

impl Row {
    /// The row made `cols` wide, padded with `fill`; `gap`, its last cell is a gap.
    pub fn end(mut self, cols: usize, fill: Cell, continues: bool, gap: bool) -> Row {
        self.cells.resize(cols, fill);
        (self.continues, self.gaps) = (continues, cols.checked_sub(1).filter(|_| gap).into_iter().collect());
        self
    }

    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// The text of `cell`, one of its cells.
    pub fn str<'a>(&'a self, cell: &'a Cell) -> &'a str {
        cell.str(&self.text)
    }

    /// Adds the text of `cells`, cells of its own, to `out`.
    pub fn push_text(&self, cells: &[Cell], out: &mut String) {
        for cell in cells {
            match cell.glyph {
                Glyph::Narrow(Text::Char(bytes)) | Glyph::Wide(Text::Char(bytes)) => out.push(decode(bytes)),
                _ => out.push_str(self.str(cell)),
            }
        }
    }

    pub fn cell(&self, col: usize) -> Option<CellRef<'_>> {
        let cell = self.cells.get(col)?;
        let width = match cell.glyph {
            Glyph::Narrow(_) => Width::One,
            Glyph::Wide(_) => Width::Two,
            Glyph::WideTail => Width::Tail,
        };
        Some(CellRef { text: self.str(cell), width, style: cell.style })
    }

    pub fn iter(&self) -> impl Iterator<Item = CellRef<'_>> {
        (0..self.cells.len()).filter_map(|col| self.cell(col))
    }

    /// Cell `col` taken out: if it has a cluster, that is put in `text` (which it then reads from).
    pub fn take(&self, col: usize, text: &mut String) -> Option<Cell> {
        let was = self.cells.get(col)?;
        let mut cell = *was;
        if let Some(Text::Cluster(at, _)) = cell.text_mut() {
            text.clear();
            text.push_str(self.str(was));
            *at = 0;
        }
        Some(cell)
    }

    pub fn continues(&self) -> bool {
        self.continues
    }

    pub fn gap(&self) -> bool {
        self.cells.len().checked_sub(1).is_some_and(|last| self.gaps.contains(&last))
    }

    /// The cells of its text: if its line goes on in the next row, all but a gap at its end.
    pub fn text(&self, goes_on: bool) -> &[Cell] {
        self.cells.split_last().filter(|_| goes_on && self.gap()).map_or(&self.cells, |(_, text)| text)
    }

    /// Writes `cell` (a blank) over `cells`. Its first cell written over, the row goes on from
    /// none; a gap written over is none.
    fn fill(&mut self, cells: Range<usize>, cell: Cell) {
        if let Some(over) = self.cells.get_mut(cells.clone()).filter(|over| !over.is_empty()) {
            over.fill(cell);
            self.continues &= cells.start > 0;
            self.gaps.retain(|gap| !cells.contains(gap));
            // (Written over whole with a blank, it has no cluster left.)
            if cells.start == 0 && cells.end >= self.cells.len() {
                self.text.clear();
            }
        }
    }

    /// Keeps `text` as the text of cell `col`, and says how many columns it takes: one character
    /// in the cell, more in the row's text (a cluster that ends that and starts `text` grows
    /// there). If the row has no room for it, not at all (`whole`) or as its first character.
    fn keep(&mut self, col: usize, text: &str, whole: bool) -> Option<(Text, usize)> {
        let mut chars = text.chars();
        let first = chars.next().unwrap_or(' ');
        if chars.next().is_none() {
            return Some((Text::char(first), width(text)));
        }
        let one = (Text::char(first), width(first.encode_utf8(&mut [0; 4])));
        let grows = self.cells.get(col).map(|cell| (cell.text_at(), self.str(cell))).and_then(|(at, old)| {
            (at? + old.len() == self.text.len() && text.starts_with(old)).then_some((at?, old.len()))
        });
        if let (Some((at, old)), Ok(len)) = (grows, u8::try_from(text.len()))
            && text.len() <= CLUSTER_MAX
            && self.text.len() + text.len() - old <= ROW_TEXT_MAX
        {
            self.text.push_str(text.get(old..).unwrap_or_default());
            return Some((Text::Cluster(u16::try_from(at).ok()?, len), width(text)));
        }
        if self.text.len() + text.len() > ROW_TEXT_MAX {
            self.compact();
        }
        match (u8::try_from(text.len()), u16::try_from(self.text.len())) {
            (Ok(len), Ok(at)) if text.len() <= CLUSTER_MAX && self.text.len() + text.len() <= ROW_TEXT_MAX => {
                self.text.push_str(text);
                Some((Text::Cluster(at, len), width(text)))
            }
            _ => (!whole).then_some(one),
        }
    }

    /// Keeps only the text that a cell has.
    fn compact(&mut self) {
        let mut text = String::new();
        for cell in &mut self.cells {
            if let Some(Text::Cluster(at, len)) = cell.text_mut() {
                let from = usize::from(*at);
                *at = u16::try_from(text.len()).unwrap_or(u16::MAX);
                text.push_str(self.text.get(from..from + usize::from(*len)).unwrap_or_default());
            }
        }
        self.text = text;
    }

    /// Writes the character `text` in `style` at `col`, and its second column after it if it is
    /// wide (if it has room for that; else nothing). Its text is kept as `keep` keeps it, and
    /// false if it was not. A gap written over is none.
    fn put(&mut self, col: usize, text: &str, style: Style, whole: bool) -> bool {
        let Some((text, columns)) = self.keep(col, text, whole) else { return false };
        let wide = usize::from(columns == 2);
        let Some(cells) = self.cells.get_mut(col..=col + wide) else { return false };
        cells.fill(Cell { glyph: Glyph::WideTail, style });
        if let Some(lead) = cells.first_mut() {
            lead.glyph = if wide == 1 { Glyph::Wide(text) } else { Glyph::Narrow(text) };
        }
        self.gaps.retain(|gap| !(col..=col + wide).contains(gap));
        true
    }

    /// Puts `cell` of row `from` after its cells, with its text (as `put` keeps it): the second
    /// column of a wide character is a blank if the first came out narrow.
    pub fn push(&mut self, cell: &Cell, from: &Row) {
        let col = self.cells.len();
        let lead = self.cells.last().is_some_and(Cell::is_wide);
        match cell.glyph {
            Glyph::WideTail if lead => self.cells.push(*cell),
            Glyph::WideTail => self.cells.push(Cell::blank(cell.style)),
            _ => {
                self.cells.extend([Cell::blank(cell.style); 2]);
                self.put(col, from.str(cell), cell.style, false);
                self.cells.truncate(col + 1);
            }
        }
    }

    /// Repairs it after cells moved: half of a wide character becomes a blank of its looks.
    fn tidy(&mut self) {
        let mut lead = false;
        for i in 0..self.cells.len() {
            let next_is_half = self.cells.get(i + 1).is_some_and(Cell::is_tail);
            let Some(cell) = self.cells.get_mut(i) else { return };
            let wide = cell.is_wide();
            if (cell.is_tail() && !lead) || (wide && !next_is_half) {
                *cell = Cell::blank(cell.style).with_style(cell.style);
            }
            lead = wide && next_is_half;
        }
    }
}

/// The rows of a screen, every one `cols` cells. They may be moved about and written over,
/// never added, taken away or made another width but by `resize`.
#[derive(Clone)]
pub(crate) struct Grid {
    cols: usize,
    rows: Vec<Row>,
}

impl Grid {
    /// `rows` made a grid of `height` rows, `cols` wide (as `resize` makes it).
    pub fn new(cols: usize, rows: Vec<Row>, height: usize, cell: Cell) -> Grid {
        let mut grid = Grid { cols, rows };
        grid.resize(cols, height, cell);
        grid
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn into_rows(self) -> Vec<Row> {
        self.rows
    }

    /// Makes it `cols` wide and `height` rows: a row is cut (a wide character cut in two
    /// leaves a blank) or padded with `cell`, and rows of `cell` come in below.
    pub fn resize(&mut self, cols: usize, height: usize, cell: Cell) {
        self.rows.resize_with(height, || Row::default().end(cols, cell, false, false));
        for row in &mut self.rows {
            if let Some(lead) = cols.checked_sub(1).and_then(|lead| row.cells.get(lead).copied())
                && row.cells.get(cols).is_some_and(Cell::is_tail)
            {
                row.fill(cols - 1..cols, Cell::blank(lead.style));
            }
            row.cells.resize(cols, cell);
            row.gaps.retain(|gap| *gap < cols);
        }
        self.cols = cols;
    }

    /// Writes `cell` over `cells` of row `row` (`Row::fill`).
    pub fn fill(&mut self, row: usize, cells: Range<usize>, cell: Cell) {
        if let Some(row) = self.rows.get_mut(row) {
            row.fill(cells, cell);
        }
    }

    /// Writes a character at `col` of row `row` (`Row::put`): false if it has no room there,
    /// or (`whole`) for all of its text.
    pub fn put(&mut self, row: usize, col: usize, text: &str, style: Style, whole: bool) -> bool {
        self.rows.get_mut(row).is_some_and(|row| row.put(col, text, style, whole))
    }

    pub fn set_continues(&mut self, row: usize, continues: bool) {
        if let Some(row) = self.rows.get_mut(row) {
            row.continues = continues;
        }
    }

    /// The last cell of row `row` is a gap.
    pub fn set_gap(&mut self, row: usize) {
        if let Some(row) = self.rows.get_mut(row)
            && let Some(last) = row.cells.len().checked_sub(1)
            && !row.gaps.contains(&last)
        {
            row.gaps.push(last);
        }
    }

    /// Row `row` made an empty line: `blank` over its first `used` cells (the rest are blanks
    /// already), going on from none and with no gap.
    pub fn empty(&mut self, row: usize, used: usize, blank: Cell) {
        if let Some(row) = self.rows.get_mut(row) {
            row.fill(0..used, blank);
            (row.continues, row.gaps) = (false, Vec::new());
            row.text.clear();
        }
    }

    /// The cells of row `row` from `col` on go `n` columns on, `blank` coming in at `col` (`on`),
    /// or back over the `n` at `col`, `blank` coming in at the row's end. What moved is no gap,
    /// and half a wide character left is a blank.
    pub fn shift(&mut self, row: usize, col: usize, n: usize, on: bool, blank: Cell) {
        if let Some(row) = self.rows.get_mut(row)
            && let Some(rest) = row.cells.get_mut(col..)
        {
            let n = n.min(rest.len());
            let keep = rest.len() - n;
            rest.rotate_left(if on { keep } else { n });
            rest.get_mut(if on { 0..n } else { keep..keep + n }).into_iter().for_each(|gone| gone.fill(blank));
            row.gaps.retain(|gap| *gap < col);
            row.tidy();
        }
    }

    /// Moves the rows `rows` up by `n` (`up`), those at the top coming in at the bottom, or down.
    pub fn rotate(&mut self, rows: RangeInclusive<usize>, n: usize, up: bool) {
        if let Some(rows) = self.rows.get_mut(rows) {
            let n = n.min(rows.len());
            if up { rows.rotate_left(n) } else { rows.rotate_right(n) }
        }
    }
}

impl Deref for Grid {
    type Target = [Row];
    fn deref(&self) -> &[Row] {
        &self.rows
    }
}

/// The scroll region (DECSTBM): its first and last rows, from 0. A region set is two rows at least
/// and on the screen (`top < bottom < rows`), else the whole screen.
#[derive(Clone, Copy)]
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
