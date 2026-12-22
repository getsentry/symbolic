use std::collections::BTreeMap;
use std::io::{self, Write};

use watto::{Pod, Writer};

use super::raw::{Header, Range};

#[derive(Clone, Copy, Debug, Default)]
#[repr(u8)]
pub enum RangeLayout {
    /// The default, original, ranges layout for a V9 cache.
    #[default]
    BinarySearch = 0,
    /// A disk optimized STree with width 64.
    STree64 = 1,
}

impl RangeLayout {
    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::BinarySearch),
            1 => Some(Self::STree64),
            _ => None,
        }
    }

    /// Serializes the `ranges` into the `writer`.
    ///
    /// The caller aligns the values as part of the source locations section.
    /// Each layout handles the alignment of its own keys.
    pub fn serialize<V: Pod>(
        self,
        ranges: BTreeMap<u32, V>,
        writer: &mut Writer<impl Write>,
    ) -> io::Result<()> {
        match self {
            Self::BinarySearch => {
                for value in ranges.values() {
                    writer.write_all(value.as_bytes())?;
                }
                writer.align_to(BinarySearch::alignment())?;
                for key in ranges.keys() {
                    writer.write_all(key.as_bytes())?;
                }
                Ok(())
            }
            Self::STree64 => STreeMap::<_, 64>::new(ranges).serialize(writer),
        }
    }
}

#[derive(Clone, Copy)]
pub enum RangeIndex<'data> {
    BinarySearch(BinarySearch<'data>),
    STree(STree<'data, 64>),
}

impl<'data> RangeIndex<'data> {
    pub fn parse(
        bytes: &'data [u8],
        offset: usize,
        header: &Header,
    ) -> Option<(Self, &'data [u8])> {
        let layout = RangeLayout::from_tag(header.range_layout)?;
        let alignment = match layout {
            RangeLayout::BinarySearch => BinarySearch::alignment(),
            RangeLayout::STree64 => STree::<64>::alignment(),
        };

        // The alignment of the `STree` is far beyond of what the internal types require, in the
        // hopes to minimize nodes spanning multiple pages.
        //
        // For example `STree::<64>` has an alignment of `256` while it only would require an alignment
        // of `4` for its internal `&[Range]` slice.
        //
        // 256 alignment works great for mmap'd files, as they are already page aligned, e.g. 4KiB,
        // but if the cache is loaded from an allocation such as a vector, the alignment may be much
        // smaller than `256`. This is fine as long as it is at least aligned enough to satisfy the
        // internal alignment requirements of `&[Range]` but we will have to cut off the right
        // amount of padding.
        let padding = offset.next_multiple_of(alignment) - offset;
        let (keys, rest) =
            Range::slice_from_prefix(bytes.get(padding..)?, header.num_ranges as usize)?;
        let index = match layout {
            RangeLayout::BinarySearch => Self::BinarySearch(BinarySearch(keys)),
            RangeLayout::STree64 => Self::STree(STree(keys)),
        };
        Some((index, rest))
    }

    /// Return the physical slot of the greatest range start at or below `addr`.
    pub fn lookup(&self, addr: u32) -> Option<usize> {
        match self {
            Self::BinarySearch(sorted) => sorted.lookup(addr),
            Self::STree(tree) => tree.lookup(addr),
        }
    }
}

#[derive(Clone, Copy)]
pub struct BinarySearch<'data>(pub &'data [Range]);

impl BinarySearch<'_> {
    const fn alignment() -> usize {
        8
    }

    fn lookup(&self, addr: u32) -> Option<usize> {
        self.0.partition_point(|key| key.0 <= addr).checked_sub(1)
    }
}

/// A borrowed [S-tree](https://en.algorithmica.org/hpc/data-structures/s-tree/).
///
/// Each node holds `WIDTH` sorted range starts (64 in SymCache v9) and has
/// up to `WIDTH + 1` children. Only the last node can be short. For example,
/// with width 2 and seven ranges the logical tree is
///
/// ```text
///                    [30 | 60]                 node 0
///                   /    |    \
///          [10 | 20] [40 | 50] [70]            nodes 1, 2, 3
/// ```
///
/// Nodes are stored breadth-first without pointers or padding. Node `n`
/// starts at slot `n * WIDTH`. Its children are numbered consecutively
/// starting at `n * (WIDTH + 1) + 1`, with one child per interval between
/// keys and one at each end.
///
/// Each key shares its slot with the corresponding range-backed source
/// location. Caller locations before these slots keep their original indices.
///
/// ```text
/// node             0       1       2     3
/// slot           0   1   2   3   4   5   6
/// locations    [ C   F | A   B | D   E | G ]
/// starts       [30  60 |10  20 |40  50 |70 ]
/// ```
///
/// For address 35, the root contributes 30 as a candidate and sends the
/// search to child 1 of the root (node 2). Both of its keys exceed 35,
/// so the result is slot 0, pointing to location C.
#[derive(Clone, Copy)]
pub struct STree<'data, const WIDTH: usize>(&'data [Range]);

impl<const WIDTH: usize> STree<'_, WIDTH> {
    /// Align the start of the key array to the size of a full node.
    const fn alignment() -> usize {
        std::mem::size_of::<[Range; WIDTH]>().next_power_of_two()
    }

    fn lookup(&self, addr: u32) -> Option<usize> {
        let mut node = STreeNode::<WIDTH>::ROOT;
        let mut best = None;

        while let Some(keys) = self.0.chunks(WIDTH).nth(node.0) {
            let child = keys.partition_point(|key| key.0 <= addr);
            // Keep the preceding key in case the child has no match.
            if child > 0 {
                best = Some(node.start() + child - 1);
            }
            node = node.child(child);
        }

        best
    }
}

#[derive(Clone, Copy)]
struct STreeNode<const WIDTH: usize>(usize);

impl<const WIDTH: usize> STreeNode<WIDTH> {
    const ROOT: Self = Self(0);

    /// Returns the first slot of this node.
    fn start(self) -> usize {
        self.0 * WIDTH
    }

    /// Returns the `i`-th child node of this node.
    fn child(self, i: usize) -> Self {
        debug_assert!(i <= WIDTH);
        Self(self.0 * (WIDTH + 1) + 1 + i)
    }

    /// Return the parent and the position of this child within it.
    fn parent(self) -> Option<(Self, usize)> {
        let index = self.0.checked_sub(1)?;
        Some((Self(index / (WIDTH + 1)), index % (WIDTH + 1)))
    }

    /// Returns the leftmost node in this sub-tree.
    ///
    /// The leftmost node contains the smallest key.
    fn leftmost(mut self, len: usize) -> Option<Self> {
        let nodes = len.div_ceil(WIDTH);
        if self.0 >= nodes {
            return None;
        }
        while self.child(0).0 < nodes {
            self = self.child(0);
        }
        Some(self)
    }
}

/// Traverses S-Tree slots in ascending key order.
///
/// ```text
///             [0, 1]
///            /   |   \
///        [2, 3] [4, 5] [6, 7]
///
/// In order: 2 3 0 4 5 1 6 7
/// ```
struct STreeInOrder<const WIDTH: usize> {
    /// The size of the S-Tree.
    size: usize,
    /// The next node and the offset within the node.
    next: Option<(STreeNode<WIDTH>, usize)>,
}

impl<const WIDTH: usize> STreeInOrder<WIDTH> {
    fn new(size: usize) -> Self {
        const { assert!(WIDTH > 0) };
        Self {
            size,
            next: STreeNode::<WIDTH>::ROOT
                .leftmost(size)
                .map(|node| (node, 0)),
        }
    }
}

impl<const WIDTH: usize> Iterator for STreeInOrder<WIDTH> {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        let (mut node, offset) = self.next.take()?;

        let slot = node.start() + offset;
        let right = offset + 1;

        if let Some(leftmost) = node.child(right).leftmost(self.size) {
            self.next = Some((leftmost, 0));
        } else if right < WIDTH && slot + 1 < self.size {
            // There is no child on the right -> advance to the next/right key in this node.
            self.next = Some((node, right));
        } else {
            // Try to find a parent with a key to the right of the sub-tree we just finished
            // traversing.
            while let Some((parent, index)) = node.parent() {
                if index < WIDTH {
                    // The parent still has more keys on the "right" to go through.
                    self.next = Some((parent, index));
                    break;
                }
                node = parent;
            }
        }

        Some(slot)
    }
}

/// A S-Tree in-memory representation built from a [`BTreeMap`].
struct STreeMap<V, const WIDTH: usize> {
    keys: Box<[Range]>,
    values: Box<[V]>,
}

impl<V: Pod, const WIDTH: usize> STreeMap<V, WIDTH> {
    fn new(ranges: BTreeMap<u32, V>) -> Self {
        let size = ranges.len();

        let mut keys = zeroed_slice(size);
        let mut values = zeroed_slice(size);

        let mut entries = ranges.into_iter();
        for (slot, (key, value)) in STreeInOrder::<WIDTH>::new(size).zip(&mut entries) {
            keys[slot] = Range(key);
            values[slot] = value;
        }
        debug_assert_eq!(entries.len(), 0, "S-tree traversal ended early");

        Self { keys, values }
    }

    fn serialize(self, writer: &mut Writer<impl Write>) -> io::Result<()> {
        writer.write_all(self.values.as_bytes())?;
        writer.align_to(STree::<WIDTH>::alignment())?;
        writer.write_all(self.keys.as_bytes())
    }
}

fn zeroed_slice<T: Pod>(len: usize) -> Box<[T]> {
    let slice = Box::<[T]>::new_zeroed_slice(len);
    // SAFETY: `Pod` guarantees that every bit pattern, including all zeros, is valid for T.
    unsafe { slice.assume_init() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stree_in_order() {
        assert!(STreeInOrder::<2>::new(8).eq([2, 3, 0, 4, 5, 1, 6, 7]));
        // A partial leaf on a new level, below the leftmost child.
        assert!(STreeInOrder::<2>::new(9).eq([8, 2, 3, 0, 4, 5, 1, 6, 7]));
    }

    /// Asserts the layout of the `STree` as described in its documentation.
    #[test]
    fn test_stree_layout() {
        let ranges = (1..=7).map(|n| (10 * n, n)).collect();

        let mut bytes = Vec::new();
        STreeMap::<_, 2>::new(ranges)
            .serialize(&mut Writer::new(&mut bytes))
            .unwrap();

        let (values, _) = u32::slice_from_prefix(&bytes, 7).unwrap();
        // Seven u32 values take 28 bytes, padded to the next 8-byte node boundary.
        let keys = Range::slice_from_bytes(&bytes[32..]).unwrap();

        assert_eq!(values, [3, 6, 1, 2, 4, 5, 7]);
        assert_eq!(keys, [30, 60, 10, 20, 40, 50, 70].map(Range));

        let tree = STree::<2>(keys);
        assert_eq!(tree.lookup(9), None);
        assert_eq!(tree.lookup(35), Some(0));
        assert_eq!(tree.lookup(65), Some(1));
        assert_eq!(tree.lookup(70), Some(6));
        assert_eq!(tree.lookup(u32::MAX), Some(6));
    }

    #[test]
    fn test_stree_empty() {
        let mut bytes = Vec::new();
        STreeMap::<u32, 64>::new(BTreeMap::new())
            .serialize(&mut Writer::new(&mut bytes))
            .unwrap();
        assert!(bytes.is_empty());
    }
}
