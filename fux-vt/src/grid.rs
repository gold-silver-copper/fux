//! A screen's cells, row by row: each row as wide as the screen, and with what its line is
//! beyond its cells; and the rows that scroll.

use crate::Cell;
use std::ops::{Deref, Range, RangeInclusive};

/// A row: its cells, whether it goes on from the row above (the text wrapped into it), and
/// which of its cells are gaps (no text: a wide character had no room in the row's last cell
/// and went to the next row whole). A gap counts while it is the last cell; one left inside
/// by a wider screen counts again if the screen is made as narrow as it was.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    cells: Vec<Cell>,
    continues: bool,
    gaps: Vec<usize>,
}

impl Row {
    /// A row of `cells`, cut or padded with `fill` to `cols`; `gap`, its last cell is a gap.
    pub fn new(mut cells: Vec<Cell>, cols: usize, fill: Cell, continues: bool, gap: bool) -> Row {
        cells.resize(cols, fill);
        Row { cells, continues, gaps: cols.checked_sub(1).filter(|_| gap).into_iter().collect() }
    }

    pub fn cells(&self) -> &[Cell] {
        &self.cells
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

    /// Writes `cell` over `cells`. Its first cell written over, the row goes on from none; a
    /// gap written over is none.
    fn fill(&mut self, cells: Range<usize>, cell: Cell) {
        if let Some(over) = self.cells.get_mut(cells.clone()).filter(|over| !over.is_empty()) {
            over.fill(cell);
            self.continues &= cells.start > 0;
            self.gaps.retain(|gap| !cells.contains(gap));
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

    /// Its rows' cells, each row's taken whole.
    pub fn into_cells(self) -> impl Iterator<Item = Vec<Cell>> {
        self.rows.into_iter().map(|row| row.cells)
    }

    /// Makes it `cols` wide and `height` rows: a row is cut (a wide character cut in two
    /// leaves a blank) or padded with `cell`, and rows of `cell` come in below.
    pub fn resize(&mut self, cols: usize, height: usize, cell: Cell) {
        self.rows.resize_with(height, || Row::new(Vec::new(), cols, cell, false, false));
        for row in &mut self.rows {
            if let Some(lead) = cols.checked_sub(1).and_then(|lead| row.cells.get(lead).copied())
                && row.cells.get(cols).is_some_and(|half| half.ch == '\0')
            {
                row.fill(cols - 1..cols, Cell::blank(lead.style));
            }
            row.cells.resize(cols, cell);
            row.gaps.retain(|gap| *gap < cols);
        }
        self.cols = cols;
    }

    /// The cells of row `row`, to be written over (never more or fewer).
    pub fn cells_mut(&mut self, row: usize) -> Option<&mut [Cell]> {
        self.rows.get_mut(row).map(|row| row.cells.as_mut_slice())
    }

    /// Writes `cell` over `cells` of row `row` (`Row::fill`).
    pub fn fill(&mut self, row: usize, cells: Range<usize>, cell: Cell) {
        if let Some(row) = self.rows.get_mut(row) {
            row.fill(cells, cell);
        }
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
        }
    }

    /// The cells of row `row` from `col` on go `n` columns on, `blank` coming in at `col` (`on`),
    /// or back over the `n` at `col`, `blank` coming in at the row's end. What moved is no gap.
    pub fn shift(&mut self, row: usize, col: usize, n: usize, on: bool, blank: Cell) {
        if let Some(row) = self.rows.get_mut(row)
            && let Some(rest) = row.cells.get_mut(col..)
        {
            let n = n.min(rest.len());
            let keep = rest.len() - n;
            rest.rotate_left(if on { keep } else { n });
            rest.get_mut(if on { 0..n } else { keep..keep + n }).into_iter().for_each(|gone| gone.fill(blank));
            row.gaps.retain(|gap| *gap < col);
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

/// The scroll region (DECSTBM): its first and last rows, from 0. One set is two rows at least and
/// on the screen (`top < bottom < rows`); else it is the whole screen.
#[derive(Clone, Copy)]
pub(crate) struct Margins {
    top: usize,
    bottom: usize,
}

impl Margins {
    /// The whole screen, of `rows` rows.
    pub(crate) fn full(rows: usize) -> Margins {
        Margins { top: 0, bottom: rows.saturating_sub(1) }
    }

    /// Rows `top` to `bottom` of a screen of `rows`, if they are a region.
    pub(crate) fn new(top: usize, bottom: usize, rows: usize) -> Option<Margins> {
        (top < bottom && bottom < rows).then_some(Margins { top, bottom })
    }

    pub(crate) fn top(self) -> usize {
        self.top
    }

    pub(crate) fn bottom(self) -> usize {
        self.bottom
    }
}
