//! Defines the Row type which makes up lines in the grid.

use std::cmp::{max, min};
use std::iter;
use std::ops::{Index, IndexMut};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::grid::GridCell;
use crate::index::Column;
use crate::term::cell::ResetDiscriminant;

/// Fewest cells [`Row::pack`] has to save. Below this the saving is about the size of the heap's
/// own overhead for a block.
const MIN_PACKED_CELLS: usize = 8;

/// A row in the grid.
///
/// A row is either plain, with a cell for every column, or packed: `inner` then ends with one cell
/// that stands for every column from there to the end. Reading a packed row by column is the same
/// as reading a plain one, and writing past what it stores makes it plain first. The cells of a
/// packed row cannot be had as a slice, which is why there is no immutable range index here.
#[derive(Default, Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Row<T> {
    inner: Vec<T>,

    /// Number of columns. Larger than `inner.len()` only while the row is packed.
    columns: u32,

    /// Maximum number of occupied entries.
    ///
    /// This is the upper bound on the number of elements in the row, which have been modified
    /// since the last reset. All cells after this point are guaranteed to be equal.
    pub(crate) occ: u32,
}

impl<T: PartialEq> PartialEq for Row<T> {
    fn eq(&self, other: &Self) -> bool {
        if self.is_packed() || other.is_packed() {
            self.columns == other.columns
                && (0..self.len()).map(Column).all(|i| self[i] == other[i])
        } else {
            self.inner == other.inner
        }
    }
}

impl<T> Row<T> {
    /// Whether the trailing cells are stored as one.
    #[inline]
    pub fn is_packed(&self) -> bool {
        self.inner.len() < self.columns as usize
    }

    /// Store the run of equal cells at the end of the row as a single cell, when that saves enough
    /// to be worth a new allocation.
    pub fn pack(&mut self)
    where
        T: Clone + PartialEq,
    {
        if self.is_packed() {
            return;
        }
        let Some((tail, body)) = self.inner.split_last() else { return };
        let used = body.iter().rposition(|cell| cell != tail).map_or(0, |i| i + 1);
        if used + 1 + MIN_PACKED_CELLS > self.inner.len() {
            return;
        }
        // A new allocation and not `shrink_to_fit`, which may leave the block at its old size.
        self.inner = self.inner[..=used].to_vec();
    }

    /// Give every column its own cell again.
    #[inline]
    fn unpack(&mut self)
    where
        T: Clone,
    {
        if self.is_packed() {
            self.unpack_slow();
        }
    }

    #[cold]
    #[inline(never)]
    fn unpack_slow(&mut self)
    where
        T: Clone,
    {
        let columns = self.columns as usize;
        if let Some(tail) = self.inner.last().cloned() {
            self.inner.reserve_exact(columns - self.inner.len());
            self.inner.resize(columns, tail);
        }
    }
}

impl<T: Default> Row<T> {
    /// Create a new terminal row.
    pub fn new(columns: usize) -> Row<T> {
        let inner = iter::repeat_with(T::default).take(columns).collect();
        Row { inner, columns: columns as u32, occ: 0 }
    }
}

impl<T: Clone + Default> Row<T> {
    /// Increase the number of columns in the row.
    #[inline]
    pub fn grow(&mut self, columns: usize) {
        if self.len() >= columns {
            return;
        }

        self.unpack();
        self.inner.resize_with(columns, T::default);
        self.columns = columns as u32;
    }

    /// Reduce the number of columns in the row.
    ///
    /// This will return all non-empty cells that were removed.
    pub fn shrink(&mut self, columns: usize) -> Option<Vec<T>>
    where
        T: GridCell,
    {
        if self.len() <= columns {
            return None;
        }

        self.unpack();
        self.columns = columns as u32;

        // Split off cells for a new row.
        let mut new_row = self.inner.split_off(columns);
        let index = new_row.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
        new_row.truncate(index);

        self.occ = min(self.occ, columns as u32);

        if new_row.is_empty() { None } else { Some(new_row) }
    }

    /// Reset all cells in the row to the `template` cell.
    #[inline]
    pub fn reset<D>(&mut self, template: &T)
    where
        T: ResetDiscriminant<D> + GridCell,
        D: PartialEq,
    {
        debug_assert!(!self.inner.is_empty());
        self.unpack();

        // Mark all cells as dirty if template cell changed.
        let len = self.inner.len();
        if self.inner[len - 1].discriminant() != template.discriminant() {
            self.occ = len as u32;
        }

        // Reset every dirty cell in the row.
        for item in &mut self.inner[0..self.occ as usize] {
            item.reset(template);
        }

        self.occ = 0;
    }
}

#[allow(clippy::len_without_is_empty)]
impl<T> Row<T> {
    #[inline]
    pub fn from_vec(vec: Vec<T>, occ: usize) -> Row<T> {
        Row { columns: vec.len() as u32, inner: vec, occ: occ as u32 }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.columns as usize
    }

    #[inline]
    pub fn last(&self) -> Option<&T> {
        self.inner.last()
    }

    /// Check if all cells in the row are empty.
    #[inline]
    pub fn is_clear(&self) -> bool
    where
        T: GridCell,
    {
        self.inner.iter().all(GridCell::is_empty)
    }
}

impl<T: Clone> Row<T> {
    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.unpack();
        self.occ = self.columns;
        self.inner.last_mut()
    }

    #[inline]
    pub fn append(&mut self, vec: &mut Vec<T>)
    where
        T: GridCell,
    {
        self.unpack();
        self.occ += vec.len() as u32;
        self.inner.append(vec);
        self.columns = self.inner.len() as u32;
    }

    #[inline]
    pub fn append_front(&mut self, mut vec: Vec<T>) {
        self.unpack();
        self.occ += vec.len() as u32;

        vec.append(&mut self.inner);
        self.inner = vec;
        self.columns = self.inner.len() as u32;
    }

    #[inline]
    pub fn front_split_off(&mut self, at: usize) -> Vec<T> {
        self.unpack();
        self.occ = self.occ.saturating_sub(at as u32);

        let mut split = self.inner.split_off(at);
        std::mem::swap(&mut split, &mut self.inner);
        self.columns = self.inner.len() as u32;
        split
    }

    /// Every cell of the row, to be changed.
    #[inline]
    pub fn cells_mut(&mut self) -> &mut [T] {
        self.range_mut(Column(0), Column(self.len()))
    }

    /// The cells from `start` up to and excluding `end`, to be changed.
    #[inline]
    pub fn range_mut(&mut self, start: Column, end: Column) -> &mut [T] {
        self.unpack();
        self.occ = max(self.occ, end.0 as u32);
        &mut self.inner[start.0..end.0]
    }
}

impl<T> Index<Column> for Row<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Column) -> &T {
        match self.inner.get(index.0) {
            Some(cell) => cell,
            None => self.tail(index),
        }
    }
}

impl<T> Row<T> {
    /// The cell that stands for `index` in a packed row.
    #[inline]
    fn tail(&self, index: Column) -> &T {
        assert!(index.0 < self.len(), "column {} of a row of {}", index.0, self.len());
        &self.inner[self.inner.len() - 1]
    }
}

impl<T: Clone> IndexMut<Column> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Column) -> &mut T {
        // The last cell of a packed row is shared, so it may not be written either.
        if index.0 + 1 >= self.inner.len() {
            self.unpack();
        }
        self.occ = max(self.occ, *index as u32 + 1);
        &mut self.inner[index.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, columns: usize) -> Row<char> {
        let mut row = Row::new(columns);
        row.reset(&' ');
        for (i, c) in text.chars().enumerate() {
            row[Column(i)] = c;
        }
        row
    }

    fn text(row: &Row<char>) -> String {
        (0..row.len()).map(|i| row[Column(i)]).collect()
    }

    #[test]
    fn a_packed_row_reads_the_same_and_stores_less() {
        for content in ["", "a", "ab cd", "12345678901"] {
            let plain = row(content, 20);
            let mut packed = plain.clone();
            packed.pack();
            assert!(packed.is_packed());
            assert_eq!(packed.inner.len(), content.len() + 1);
            assert_eq!(packed.inner.capacity(), packed.inner.len());
            assert_eq!((packed.len(), text(&packed)), (20, text(&plain)));
            assert_eq!(packed.last(), plain.last());
            assert_eq!(packed, plain);
            assert_eq!(plain, packed);
        }
    }

    #[test]
    fn a_row_with_little_to_save_stays_plain() {
        let mut full = row("0123456789ab", 20);
        full.pack();
        assert!(!full.is_packed());
        let mut empty = Row::<char>::from_vec(Vec::new(), 0);
        empty.pack();
        assert!(!empty.is_packed());
    }

    #[test]
    fn writing_changes_one_cell_wherever_it_is() {
        for column in [0, 2, 3, 4, 19] {
            let mut plain = row("abc", 20);
            let mut packed = plain.clone();
            packed.pack();
            plain[Column(column)] = 'x';
            packed[Column(column)] = 'x';
            assert_eq!(text(&packed), text(&plain), "column {column}");
            assert_eq!(packed.occ, plain.occ);
        }
    }

    #[test]
    #[should_panic(expected = "column 20 of a row of 20")]
    fn a_column_past_a_packed_row_is_still_an_error() {
        let mut packed = row("abc", 20);
        packed.pack();
        let _ = packed[Column(20)];
    }

    /// Every operation that changes a row's shape, on a packed row and on a plain one.
    #[test]
    fn operations_do_not_see_the_packing() {
        type Op = fn(&mut Row<char>) -> Vec<char>;
        let ops: [Op; 9] = [
            |r| {
                r.grow(30);
                Vec::new()
            },
            |r| r.shrink(2).unwrap_or_default(),
            |r| r.shrink(10).unwrap_or_default(),
            |r| {
                r.reset(&'-');
                Vec::new()
            },
            |r| {
                r.append(&mut vec!['x', 'y']);
                Vec::new()
            },
            |r| {
                r.append_front(vec!['x', 'y']);
                Vec::new()
            },
            |r| r.front_split_off(2),
            |r| {
                *r.last_mut().unwrap() = 'z';
                Vec::new()
            },
            |r| {
                r.cells_mut().swap(0, 19);
                Vec::new()
            },
        ];
        for (i, op) in ops.into_iter().enumerate() {
            let mut plain = row("abc", 20);
            let mut packed = plain.clone();
            packed.pack();
            assert!(packed.is_packed());
            assert_eq!(op(&mut packed), op(&mut plain), "operation {i}");
            assert_eq!(text(&packed), text(&plain), "operation {i}");
            assert_eq!((packed.len(), packed.occ), (plain.len(), plain.occ), "operation {i}");
        }
    }
}
