use std::io::{self, Write};
use std::num::NonZeroUsize;

use watto::{Pod, Writer};

use crate::utils::Reader;

/// An efficient way of storing a sorted map in a SymCache.
///
/// This is accomplished by serializing the keys of the map in sorted, ascending order
/// and searching using a binary search. This is combined with an optional sparse index
/// to reduce the search space to a minimum.
#[derive(Copy, Clone)]
pub struct Index {
    block_size: usize,
    min_blocks: usize,
}

impl Index {
    /// Returns a preset using a block size of `4 KiB` and minimum `4` blocks.
    pub fn enabled() -> Self {
        // Note: if any of these values change, the cache becomes incompatible.
        Self {
            block_size: 4096,
            min_blocks: 4,
        }
    }

    /// Returns an index preset which does not write a sparse index.
    pub fn disabled() -> Self {
        Self {
            block_size: 0,
            min_blocks: 0,
        }
    }

    /// Reads the raw keys from the `reader`.
    ///
    /// This does not yet read the index, the index must later be supplied with [`IndexReader::with_index`].
    pub fn read<'data, T: Pod>(
        self,
        reader: &mut Reader<'data>,
        num: usize,
    ) -> Option<IndexReader<'data, T>> {
        const { assert!(std::mem::align_of::<T>() <= 8) };
        reader.align_to(8)?;

        let layout = self.layout::<T>(reader.position(), num);
        let keys = reader.read_slice(num)?;

        Some(IndexReader {
            keys,
            index: &[],
            layout,
        })
    }

    /// Writes the `keys` to the `writer` and returns a [`BuiltIndex`] which can be written later.
    pub fn write<'data, T: Pod + Clone + 'data>(
        self,
        writer: &mut Writer<impl Write>,
        keys: impl ExactSizeIterator<Item = &'data T>,
    ) -> io::Result<BuiltIndex<T>> {
        const { assert!(std::mem::align_of::<T>() <= 8) };
        writer.align_to(8)?;

        let layout = self.layout::<T>(writer.position(), keys.len());
        let Some(layout) = layout else {
            for key in keys {
                writer.write_all(key.as_bytes())?;
            }
            return Ok(BuiltIndex(Vec::new()));
        };

        let mut next = layout.first_block_len;
        let mut index = Vec::with_capacity(layout.index_len(keys.len()));
        for (i, key) in keys.enumerate() {
            if i == next {
                index.push(key.clone());
                next += layout.keys_per_block.get();
            }
            writer.write_all(key.as_bytes())?;
        }

        Ok(BuiltIndex(index))
    }

    fn layout<T: Pod>(&self, position: usize, keys: usize) -> Option<Layout> {
        Layout::new::<T>(self.block_size, position).filter(|layout| {
            // Technically this isn't quite correct because of the `first_block_len`
            // logic, but we only use this as an estimate.
            //
            // This logic must not change as the serialization format depends on this.
            let num_blocks = keys.div_ceil(layout.keys_per_block.get());
            num_blocks >= self.min_blocks
        })
    }
}

pub struct IndexReader<'data, T> {
    /// The full search space of keys.
    keys: &'data [T],
    /// The sparse index for `keys`.
    index: &'data [T],
    /// The layout of the index.
    ///
    /// `None` indicates there is no index in the cache.
    layout: Option<Layout>,
}

impl<'data, T: Pod> IndexReader<'data, T> {
    pub fn with_index(self, reader: &mut Reader<'data>) -> Option<Self> {
        let Some(layout) = self.layout else {
            return Some(self);
        };

        let index_size = layout.index_len(self.keys.len());
        if index_size == 0 {
            return Some(self);
        }

        let index = reader.read_slice_aligned(8, index_size.try_into().ok()?)?;
        Some(Self { index, ..self })
    }

    /// Returns a reference to the contained keys.
    pub fn keys(&self) -> &'data [T] {
        self.keys
    }

    /// Returns the slot of the last key at or below `needle`.
    pub fn lookup<S>(&self, needle: &S) -> Option<usize>
    where
        T: PartialOrd<S>,
    {
        let (offset, keys) = self
            .layout
            .filter(|_| !self.index.is_empty())
            .map(|layout| match self.index.partition_point(|k| k <= needle) {
                0 => (0, &self.keys[..layout.first_block_len]),
                block => {
                    let stride = layout.keys_per_block.get();
                    let offset = layout.first_block_len + (block - 1) * stride;
                    let tail = &self.keys[offset..];
                    (offset, &tail[..stride.min(tail.len())])
                }
            })
            .unwrap_or((0, self.keys));

        (offset + keys.partition_point(|key| key <= needle)).checked_sub(1)
    }
}

impl<'data, T> Copy for IndexReader<'data, T> {}

impl<'data, T> Clone for IndexReader<'data, T> {
    fn clone(&self) -> Self {
        *self
    }
}

#[must_use = "the index does nothing unless written"]
pub struct BuiltIndex<T>(Vec<T>);

impl<T> BuiltIndex<T> {
    pub fn write(&self, writer: &mut Writer<impl Write>) -> io::Result<()>
    where
        T: Pod,
    {
        // For V9 compatibility reasons we only conditionally write the padding here,
        // this should all be reworked for V10, where the data and the sparse index are written
        // together within a single aligned byte slice.
        if !self.0.is_empty() {
            writer.align_to(8)?;
            writer.write_all(self.0.as_bytes())?;
        }

        Ok(())
    }
}

/// Block lengths in keys. The first block runs to the next block boundary in the file.
#[derive(Clone, Copy)]
struct Layout {
    first_block_len: usize,
    keys_per_block: NonZeroUsize,
}

impl Layout {
    /// Creates a new [`Layout`] from the `block_size` and current position in the cache.
    ///
    /// Returns `None` when the block size is smaller than the size of `T`.
    fn new<T: Pod>(block_size: usize, position: usize) -> Option<Self> {
        const { assert!(std::mem::size_of::<T>() > 0) };
        let key_size = std::mem::size_of::<T>();

        let keys_per_block = NonZeroUsize::new(block_size / key_size)?;
        let first_block_len = (block_size - position % block_size) / key_size;

        Some(Self {
            first_block_len,
            keys_per_block,
        })
    }

    /// Returns the length of the index.
    ///
    /// The length of the index can be directly derived from the amount of keys.
    fn index_len(self, keys: usize) -> usize {
        keys.saturating_sub(self.first_block_len)
            .div_ceil(self.keys_per_block.get())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn serialize(index: Index, keys: &[u32], prefix: &[u8]) -> Vec<u8> {
        let mut writer = Writer::new(Vec::new());
        writer.write_all(prefix).unwrap();
        let built = index.write(&mut writer, keys.iter()).unwrap();
        built.write(&mut writer).unwrap();
        writer.into_inner()
    }

    #[test]
    fn test_lookup() {
        let index = Index {
            block_size: 16,
            min_blocks: 1,
        };

        let keys = [10, 20, 30, 40, 50, 60, 70, 80, 90];

        // Serialize the keys with an 8 byte prefix, which leaves enough room for two keys in the
        // first block:
        // | -- -- 10 20 | 30 40 50 60 | 70 80 90 -- |
        let bytes = serialize(index, &keys, &[0; 8]);
        let mut reader = Reader::new(&bytes);

        // Skip the prefix.
        let _ = reader.read_slice::<u8>(8).unwrap();

        let plain = index.read::<u32>(&mut reader, keys.len()).unwrap();
        let indexed = plain.with_index(&mut reader).unwrap();

        assert_eq!(plain.keys(), keys);
        assert_eq!(indexed.keys(), keys);
        assert_eq!(indexed.index, [30, 70]);

        for needle in 0..=100 {
            let expected = match keys.binary_search(&needle) {
                Ok(i) => Some(i),
                Err(i) => i.checked_sub(1),
            };
            assert_eq!(plain.lookup(&needle), expected);
            assert_eq!(indexed.lookup(&needle), expected);
        }
    }

    proptest! {
        #[test]
        fn test_lookup_matches_sorted_keys(
            mut keys in prop::collection::vec(0u32..=255, 0..=256),
            offset in 1usize..=256,
            block_size in prop::sample::select(vec![0usize, 4, 8, 16, 32, 64, 128, 256]),
        ) {
            keys.sort_unstable();

            let index = Index { block_size, min_blocks: 4 };
            let bytes = serialize(index, &keys, &[0; 256][..offset]);

            let mut reader = Reader::new(&bytes);
            reader.read_slice::<u8>(offset).unwrap();

            let ranges = index.read::<u32>(&mut reader, keys.len()).unwrap();
            let indexed = ranges.with_index(&mut reader).unwrap();

            prop_assert_eq!(indexed.keys(), keys.as_slice());
            // Keys and index have been fully consumed.
            prop_assert_eq!(reader.position(), reader.len());

            for needle in 0..=256 {
                let expected = keys.partition_point(|&key| key <= needle).checked_sub(1);
                prop_assert_eq!(indexed.lookup(&needle), expected, "needle = {}", needle);
            }
        }
    }
}
