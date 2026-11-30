//! A screen's cells, row by row: each row as wide as the screen, and with what its line is
//! beyond its cells.

use crate::Cell;
use std::ops::{Deref, DerefMut, Range};

/// A row: its cells, whether it goes on from the row above (the text wrapped into it), and
/// whether its last cell is a gap (no text: a wide character had no room in it and went to
/// the next row whole).
#[derive(Clone, Debug)]
pub(crate) struct Row {
    cells: Vec<Cell>,
    continues: bool,
    gap: bool,
}

impl Row {
    pub fn new(cells: Vec<Cell>, continues: bool, gap: bool) -> Row {
        Row { cells, continues, gap }
    }

    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// Its cells, to be written over (never more or fewer).
    pub fn cells_mut(&mut self) -> &mut [Cell] {
        &mut self.cells
    }

    pub fn continues(&self) -> bool {
        self.continues
    }

    pub fn gap(&self) -> bool {
        self.gap
    }

    pub fn set_continues(&mut self, continues: bool) {
        self.continues = continues;
    }

    pub fn set_gap(&mut self, gap: bool) {
        self.gap = gap;
    }

    /// The cells of its text: if its line goes on in the next row, all but a gap at its end.
    pub fn text(&self, goes_on: bool) -> &[Cell] {
        let gap = usize::from(goes_on && self.gap);
        self.cells.get(..self.cells.len().saturating_sub(gap)).unwrap_or(&self.cells)
    }

    /// Writes `cell` over `cells`. Its first cell written over, the row goes on from none; its
    /// last, that is no gap.
    pub fn fill(&mut self, cells: Range<usize>, cell: Cell) {
        let len = self.cells.len();
        if let Some(over) = self.cells.get_mut(cells.clone()).filter(|over| !over.is_empty()) {
            over.fill(cell);
            self.continues &= cells.start > 0;
            self.gap &= cells.end < len;
        }
    }
}

/// The rows of a screen, every one `cols` cells. They may be moved about, never added, taken
/// away or made another width but by `resize`.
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

    /// Makes it `cols` wide and `height` rows: a row is cut (a wide character cut in two
    /// leaves a blank) or padded with `cell`, and rows of `cell` come in below.
    pub fn resize(&mut self, cols: usize, height: usize, cell: Cell) {
        self.rows.resize_with(height, || Row::new(Vec::new(), false, false));
        for row in &mut self.rows {
            if let Some(lead) = cols.checked_sub(1).and_then(|lead| row.cells.get(lead).copied())
                && row.cells.get(cols).is_some_and(|half| half.ch == '\0')
            {
                row.fill(cols - 1..cols, Cell::blank(lead.style));
            }
            if row.cells.len() != cols {
                row.cells.resize(cols, cell);
                row.gap = false;
            }
        }
        self.cols = cols;
    }
}

impl Deref for Grid {
    type Target = [Row];
    fn deref(&self) -> &[Row] {
        &self.rows
    }
}

impl DerefMut for Grid {
    fn deref_mut(&mut self) -> &mut [Row] {
        &mut self.rows
    }
}
