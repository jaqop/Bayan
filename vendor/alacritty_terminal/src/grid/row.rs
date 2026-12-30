//! Defines the Row type which makes up lines in the grid.

use std::cell::OnceCell;
use std::cmp::{max, min};
use std::iter;
use std::ops::{Index, IndexMut};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::grid::GridCell;
use crate::index::Column;
use crate::term::cell::{Flags, ResetDiscriminant};

/// Fewest cells [`Row::pack`] has to save. Below this the saving is about the size of the heap's
/// own overhead for a block.
const MIN_PACKED_CELLS: usize = 8;

/// The heap's bookkeeping for a frozen row: two more blocks than a plain one, and [`Frozen`] itself.
const FROZEN_OVERHEAD: usize = 80;

/// The stored cells of a packed row, encoded with [`GridCell::freeze`].
#[derive(Clone, Debug)]
struct Frozen<T> {
    bytes: Box<[u8]>,

    /// The cells again, from the first read until [`Row::drop_thawed`].
    thawed: OnceCell<Box<[T]>>,

    /// How many cells there are.
    len: u32,

    /// The last of them, which stands for the rest of the columns, is an empty one.
    blank_tail: bool,

    /// The cell before that blank end wraps, see [`Row::wrap_end`].
    broken: bool,
}

impl<T: GridCell> Frozen<T> {
    #[inline]
    fn cells(&self) -> &[T] {
        self.thawed.get_or_init(|| T::thaw(&self.bytes).into_boxed_slice())
    }
}

#[cfg(feature = "serde")]
fn no_frozen<T>() -> Option<Box<Frozen<T>>> {
    None
}

/// A row in the grid.
///
/// A row is either plain, with a cell for every column, or packed: its last stored cell then stands
/// for every column from there to the end. The stored cells of a packed row are in `inner`, or
/// encoded as bytes in `frozen` where that is smaller. Reading a packed row by column is the same as
/// reading a plain one, and writing past what it stores makes it plain first. The cells of a packed
/// row cannot be had as a slice, which is why there is no immutable range index here.
#[derive(Default, Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Row<T> {
    /// Empty while the row is frozen.
    inner: Vec<T>,

    /// The stored cells as bytes.
    #[cfg_attr(feature = "serde", serde(skip, default = "no_frozen"))]
    frozen: Option<Box<Frozen<T>>>,

    /// Number of columns. Larger than `inner.len()` only while the row is packed.
    columns: u32,

    /// Maximum number of occupied entries.
    ///
    /// This is the upper bound on the number of elements in the row, which have been modified
    /// since the last reset. All cells after this point are guaranteed to be equal.
    pub(crate) occ: u32,
}

impl<T: GridCell + PartialEq> PartialEq for Row<T> {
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

    /// The cells written since the row was last cleared: the ones after them are blank. `None` for a
    /// packed row, which does not store each of its cells.
    #[inline]
    pub fn written(&self) -> Option<&[T]> {
        (!self.is_packed()).then(|| &self.inner[..min(self.occ as usize, self.inner.len())])
    }

    /// Whether the cells are stored as bytes.
    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.frozen.is_some()
    }

    /// Whether a read of the frozen row left its cells behind.
    #[inline]
    pub fn is_thawed(&self) -> bool {
        self.frozen.as_ref().is_some_and(|frozen| frozen.thawed.get().is_some())
    }

    /// Ask the processor for the cells a [`Row::reset`] is about to read. Only a hint: nothing is
    /// read here, and a frozen row, which is dropped undecoded, has no cells to ask for.
    #[inline]
    pub(crate) fn prefetch(&self) {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};

            const CACHE_LINE: usize = 64;
            let used = &self.inner[..min(self.occ as usize, self.inner.len())];
            let start = used.as_ptr().cast::<i8>();
            for offset in (0..std::mem::size_of_val(used)).step_by(CACHE_LINE) {
                // SAFETY: `offset` is inside `used`, and a prefetch does not access memory.
                unsafe { _mm_prefetch::<_MM_HINT_T0>(start.add(offset)) };
            }
        }
    }

    /// Forget the cells a read of a frozen row left behind.
    #[inline]
    pub fn drop_thawed(&mut self) {
        if let Some(frozen) = &mut self.frozen {
            frozen.thawed.take();
        }
    }
}

impl<T: GridCell> Row<T> {
    /// Store the row in as little memory as its content needs: the run of equal cells at the end as
    /// a single cell, and what is left as bytes. Nothing changes where that saves too little to be
    /// worth new allocations.
    pub fn pack(&mut self)
    where
        T: Default + PartialEq,
    {
        if self.is_frozen() {
            return;
        }
        let Some((tail, body)) = self.inner.split_last() else { return };
        let used = body.iter().rposition(|cell| cell != tail).map_or(0, |i| i + 1);
        let stored = &self.inner[..=used];

        let budget = std::mem::size_of_val(stored).saturating_sub(FROZEN_OVERHEAD);
        if budget > 0 {
            if let Some(bytes) = T::freeze(stored, budget) {
                let blank_tail = *tail == T::default();
                let broken = blank_tail && self.wrap_end().is_some();
                let len = stored.len() as u32;
                let thawed = OnceCell::new();
                self.frozen = Some(Box::new(Frozen { bytes, thawed, len, blank_tail, broken }));
                self.inner = Vec::new();
                return;
            }
        }

        if used + 1 + MIN_PACKED_CELLS <= self.inner.len() {
            // A new allocation and not `shrink_to_fit`, which may leave the block at its old size.
            self.inner = self.inner[..=used].to_vec();
        }
    }

    /// The cells that are stored, however they are.
    #[inline]
    pub(crate) fn stored(&self) -> &[T] {
        match &self.frozen {
            Some(frozen) => frozen.cells(),
            None => &self.inner,
        }
    }

    /// Whether the last cell is known to be an empty one, without decoding a frozen row.
    #[inline]
    pub(crate) fn ends_blank(&self) -> bool {
        self.frozen.as_ref().is_some_and(|frozen| frozen.blank_tail)
    }

    /// The column after the last cell of a row that goes on in the next one.
    ///
    /// It is the last column, or before that where a resize left a line broken at the top of the
    /// screen.
    pub fn wrap_end(&self) -> Option<usize> {
        if self.frozen.as_ref().is_some_and(|frozen| frozen.blank_tail && !frozen.broken) {
            return None;
        }
        let cells = self.stored();
        let last = cells.iter().rposition(|cell| !cell.is_empty())?;
        cells[last].flags().contains(Flags::WRAPLINE).then_some(last + 1)
    }

    /// Give every column its own cell again.
    #[inline]
    fn unpack(&mut self) {
        if self.is_packed() {
            self.unpack_slow();
        }
    }

    #[cold]
    #[inline(never)]
    fn unpack_slow(&mut self) {
        let columns = self.columns as usize;
        if let Some(mut frozen) = self.frozen.take() {
            self.inner = match frozen.thawed.take() {
                Some(cells) => cells.into_vec(),
                None => T::thaw(&frozen.bytes),
            };
        }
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
        Row { inner, frozen: None, columns: columns as u32, occ: 0 }
    }
}

impl<T: GridCell + Default> Row<T> {
    /// Increase the number of columns in the row.
    #[inline]
    pub fn grow(&mut self, columns: usize) {
        if self.len() >= columns {
            return;
        }

        // The new columns are what the tail stands for already.
        if !self.ends_blank() {
            self.unpack();
            // The old cells may differ from the new ones, so none of them is past `occ` any more.
            self.occ = self.columns;
            self.inner.resize_with(columns, T::default);
        }
        self.columns = columns as u32;
    }

    /// Reduce the number of columns in the row.
    ///
    /// This will return all non-empty cells that were removed.
    pub fn shrink(&mut self, columns: usize) -> Option<Vec<T>> {
        if self.len() <= columns {
            return None;
        }

        // Only empty columns go, which a frozen row does not store one by one.
        if self.frozen.as_ref().is_some_and(|f| f.blank_tail && f.len as usize <= columns) {
            self.columns = columns as u32;
            self.occ = min(self.occ, self.columns);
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
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        debug_assert!(self.columns > 0);

        // Nothing of a frozen row is kept, so it is not decoded.
        if self.frozen.take().is_some() {
            let mut cell = T::default();
            cell.reset(template);
            self.inner = vec![cell; self.columns as usize];
            self.occ = 0;
            return;
        }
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
        Row { columns: vec.len() as u32, inner: vec, frozen: None, occ: occ as u32 }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.columns as usize
    }

    #[inline]
    pub fn last(&self) -> Option<&T>
    where
        T: GridCell,
    {
        self.stored().last()
    }

    /// Check if all cells in the row are empty.
    #[inline]
    pub fn is_clear(&self) -> bool
    where
        T: GridCell,
    {
        self.stored().iter().all(GridCell::is_empty)
    }
}

impl<T: GridCell> Row<T> {
    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.unpack();
        self.occ = self.columns;
        self.inner.last_mut()
    }

    #[inline]
    pub fn append(&mut self, vec: &mut Vec<T>) {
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

impl<T: GridCell> Index<Column> for Row<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Column) -> &T {
        match self.inner.get(index.0) {
            Some(cell) => cell,
            None => self.tail(index),
        }
    }
}

impl<T: GridCell> Row<T> {
    /// The cell for `index` in a packed row, where `inner` does not have it.
    #[inline]
    fn tail(&self, index: Column) -> &T {
        assert!(index.0 < self.len(), "column {} of a row of {}", index.0, self.len());
        let stored = self.stored();
        &stored[min(index.0, stored.len() - 1)]
    }
}

impl<T: GridCell> IndexMut<Column> for Row<T> {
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
