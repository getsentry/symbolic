use symbolic_common::AsSelf;
use watto::{align_to, Pod, StringTable};

use crate::{ScopeLookupResult, SourcePosition};

use super::raw;

/// A resolved Source Location with file, line, column and scope information.
#[derive(Debug, PartialEq)]
pub struct SourceLocation<'data> {
    /// The source file this location belongs to.
    file: Option<File<'data>>,
    /// The source line.
    line: u32,
    /// The source column.
    column: u32,
    /// The `name` of the source location.
    name: Option<&'data str>,
    /// The scope containing this source location.
    scope: ScopeLookupResult<'data>,
}

impl<'data> SourceLocation<'data> {
    /// The source file this location belongs to.
    pub fn file(&self) -> Option<File<'data>> {
        self.file
    }

    /// The number of the source line.
    pub fn line(&self) -> u32 {
        self.line
    }

    /// The number of the source column.
    pub fn column(&self) -> u32 {
        self.column
    }

    /// The `name` of this source location as it is defined in the SourceMap.
    ///
    /// This can be useful when inferring the name of a scope from the callers call expression.
    pub fn name(&self) -> Option<&'data str> {
        self.name
    }

    /// The contents of the source line.
    pub fn line_contents(&self) -> Option<&'data str> {
        self.file().and_then(|file| file.line(self.line as usize))
    }

    /// The scope containing this source location.
    pub fn scope(&self) -> ScopeLookupResult<'data> {
        self.scope
    }

    /// The name of the source file this location belongs to.
    pub fn file_name(&self) -> Option<&'data str> {
        self.file.and_then(|file| file.name)
    }

    /// The source of the file this location belongs to.
    pub fn file_source(&self) -> Option<&'data str> {
        self.file.and_then(|file| file.source())
    }
}

/// Returns the bytes of the string at `offset` in a `watto::StringTable` buffer, without a UTF-8
/// check.
///
/// A string is an unsigned LEB128 length, then that many bytes. `watto` only exposes a read that
/// checks the whole string as UTF-8. For an embedded source, that check costs time in proportion
/// to the file size on every lookup. [`File`] checks only the part that a caller asks for.
fn read_string_bytes(buffer: &[u8], offset: usize) -> Option<&[u8]> {
    let mut len = 0usize;
    let mut shift = 0u32;
    let mut pos = offset;
    loop {
        let byte = *buffer.get(pos)?;
        pos += 1;
        let part = usize::from(byte & 0x7f);
        let shifted = part.checked_shl(shift)?;
        // `checked_shl` drops high bits. A length that does not fit in `usize` is corrupt.
        if shifted >> shift != part {
            return None;
        }
        len |= shifted;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    buffer.get(pos..pos.checked_add(len)?)
}

type Result<T, E = Error> = std::result::Result<T, E>;

/// A cached SourceMap lookup index.
///
/// This allows quick lookup inside SourceMaps via the [`lookup`](Self::lookup) method.
#[derive(Clone)]
pub struct SourceMapCache<'data> {
    header: &'data raw::Header,
    min_source_positions: &'data [raw::MinifiedSourcePosition],
    orig_source_locations: &'data [raw::OriginalSourceLocation],
    files: &'data [raw::File],
    line_offsets: &'data [raw::LineOffset],
    string_bytes: &'data [u8],
}

impl<'slf, 'a: 'slf> AsSelf<'slf> for SourceMapCache<'a> {
    type Ref = SourceMapCache<'slf>;

    fn as_self(&'slf self) -> &'slf Self::Ref {
        self
    }
}

impl std::fmt::Debug for SourceMapCache<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceMapCache")
            .field("version", &self.header.version)
            .field("mappings", &self.header.num_mappings)
            .field("files", &self.header.num_files)
            .field("line_offsets", &self.header.num_line_offsets)
            .field("string_bytes", &self.header.string_bytes)
            .finish()
    }
}

impl<'data> SourceMapCache<'data> {
    /// Parses a raw buffer containing a serialized [`SourceMapCache`].
    #[tracing::instrument(level = "trace", name = "SourceMapCache::parse", skip_all)]
    pub fn parse(buf: &'data [u8]) -> Result<Self> {
        let (header, buf) = raw::Header::ref_from_prefix(buf).ok_or(Error::Header)?;

        if header.magic == raw::SOURCEMAPCACHE_MAGIC_FLIPPED {
            return Err(Error::WrongEndianness);
        }
        if header.magic != raw::SOURCEMAPCACHE_MAGIC {
            return Err(Error::WrongFormat);
        }
        if header.version != raw::SOURCEMAPCACHE_VERSION {
            return Err(Error::WrongVersion);
        }

        let (_, buf) = align_to(buf, 8).ok_or(Error::SourcePositions)?;
        let num_mappings = header.num_mappings as usize;
        let (min_source_positions, buf) =
            raw::MinifiedSourcePosition::slice_from_prefix(buf, num_mappings)
                .ok_or(Error::SourcePositions)?;

        let (_, buf) = align_to(buf, 8).ok_or(Error::SourcePositions)?;
        let (orig_source_locations, buf) =
            raw::OriginalSourceLocation::slice_from_prefix(buf, num_mappings)
                .ok_or(Error::SourceLocations)?;

        let (_, buf) = align_to(buf, 8).ok_or(Error::Files)?;
        let (files, buf) =
            raw::File::slice_from_prefix(buf, header.num_files as usize).ok_or(Error::Files)?;

        let (_, buf) = align_to(buf, 8).ok_or(Error::LineOffsets)?;
        let (line_offsets, buf) =
            raw::LineOffset::slice_from_prefix(buf, header.num_line_offsets as usize)
                .ok_or(Error::LineOffsets)?;

        let (_, buf) = align_to(buf, 8).ok_or(Error::StringBytes)?;
        let string_bytes = header.string_bytes as usize;
        let string_bytes = buf.get(..string_bytes).ok_or(Error::StringBytes)?;

        Ok(Self {
            header,
            min_source_positions,
            orig_source_locations,
            files,
            line_offsets,
            string_bytes,
        })
    }

    /// Resolves a string reference to the pointed-to `&str` data.
    fn get_string(&self, offset: u32) -> Option<&'data str> {
        StringTable::read(self.string_bytes, offset as usize).ok()
    }

    fn resolve_file(&self, raw_file: &raw::File) -> Option<File<'data>> {
        let name = self.get_string(raw_file.name_offset);
        let source = read_string_bytes(self.string_bytes, raw_file.source_offset as usize);
        let line_offsets = self
            .line_offsets
            .get(raw_file.line_offsets_start as usize..raw_file.line_offsets_end as usize)?;
        Some(File {
            name,
            source,
            line_offsets,
        })
    }

    /// Looks up a [`SourcePosition`] in the minified source and resolves it
    /// to the original [`SourceLocation`].
    #[tracing::instrument(level = "trace", name = "SourceMapCache::lookup", skip_all)]
    pub fn lookup(&self, sp: SourcePosition) -> Option<SourceLocation<'_>> {
        let idx = match self.min_source_positions.binary_search(&sp.into()) {
            Ok(idx) => idx,
            Err(0) => return None,
            Err(idx) => idx - 1,
        };

        // If the token has a lower minified line number,
        // it actually belongs to the previous line. That means it should
        // not match.
        if self.min_source_positions.get(idx)?.line < sp.line {
            return None;
        }

        let sl = self.orig_source_locations.get(idx)?;

        // If file, line, and column are all absent (== `u32::MAX`), this location is simply unmapped.
        if sl.file_idx == raw::NO_FILE_SENTINEL && sl.line == u32::MAX && sl.column == u32::MAX {
            return None;
        }

        let line = sl.line;
        let column = sl.column;

        let file = self
            .files
            .get(sl.file_idx as usize)
            .and_then(|raw_file| self.resolve_file(raw_file));

        let name = match sl.name_idx {
            raw::NO_NAME_SENTINEL => None,
            idx => self.get_string(idx),
        };

        let scope = match sl.scope_idx {
            raw::GLOBAL_SCOPE_SENTINEL => ScopeLookupResult::Unknown,
            raw::ANONYMOUS_SCOPE_SENTINEL => ScopeLookupResult::AnonymousScope,
            idx => self
                .get_string(idx)
                .map_or(ScopeLookupResult::Unknown, ScopeLookupResult::NamedScope),
        };

        Some(SourceLocation {
            file,
            line,
            column,
            name,
            scope,
        })
    }

    /// Returns an iterator over all files in the cache.
    pub fn files(&'data self) -> Files<'data> {
        Files::new(self)
    }
}

/// An Error that can happen when parsing a [`SourceMapCache`].
#[derive(thiserror::Error, Debug)]
#[non_exhaustive]
pub enum Error {
    /// The file was generated by a system with different endianness.
    #[error("endianness mismatch")]
    WrongEndianness,
    /// The file magic does not match.
    #[error("wrong format magic")]
    WrongFormat,
    /// The format version in the header is wrong/unknown.
    #[error("unknown SymCache version")]
    WrongVersion,
    /// The buffer has an invalid header.
    #[error("invalid header")]
    Header,
    /// The buffer has invalid source positions.
    #[error("invalid source positions")]
    SourcePositions,
    /// The buffer has invalid source locations.
    #[error("invalid source locations")]
    SourceLocations,
    /// The buffer has an invalid string table.
    #[error("invalid string bytes")]
    StringBytes,
    /// The buffer has invalid files.
    #[error("invalid files")]
    Files,
    /// The buffer has invalid line offsets.
    #[error("invalid line offsets")]
    LineOffsets,
}

/// An original source file embedded in a [`SourceMapCache`].
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct File<'data> {
    name: Option<&'data str>,
    source: Option<&'data [u8]>,
    line_offsets: &'data [raw::LineOffset],
}

impl<'data> File<'data> {
    /// Returns the name of this file.
    pub fn name(&self) -> Option<&'data str> {
        self.name
    }

    /// Returns the source of this file.
    pub fn source(&self) -> Option<&'data str> {
        std::str::from_utf8(self.source?).ok()
    }

    /// Returns the requested source line if possible.
    pub fn line(&self, line_no: usize) -> Option<&'data str> {
        let source = self.source?;
        let from = self.line_offsets.get(line_no).copied()?.0 as usize;
        let next_line_no = line_no.checked_add(1);
        let to = next_line_no
            .and_then(|next_line_no| self.line_offsets.get(next_line_no))
            .map_or(source.len(), |lo| lo.0 as usize);
        std::str::from_utf8(source.get(from..to)?).ok()
    }
}

/// Iterator returned by [`SourceMapCache::files`].
pub struct Files<'data> {
    cache: &'data SourceMapCache<'data>,
    raw_files: std::slice::Iter<'data, raw::File>,
}

impl<'data> Files<'data> {
    fn new(cache: &'data SourceMapCache<'data>) -> Self {
        let raw_files = cache.files.iter();
        Self { cache, raw_files }
    }
}

impl<'data> Iterator for Files<'data> {
    type Item = File<'data>;

    fn next(&mut self) -> Option<Self::Item> {
        self.raw_files
            .next()
            .and_then(|raw_file| self.cache.resolve_file(raw_file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SourceMapCacheWriter;

    #[test]
    fn read_string_bytes_lengths() {
        assert_eq!(
            read_string_bytes(&[3, b'a', b'b', b'c'], 0),
            Some(&b"abc"[..])
        );
        // A two-byte length: 0x80 0x01 is 128.
        let mut buf = vec![0x80, 0x01];
        buf.extend(std::iter::repeat_n(b'x', 128));
        assert_eq!(read_string_bytes(&buf, 0).map(<[u8]>::len), Some(128));
        // The declared length is longer than the buffer.
        assert_eq!(read_string_bytes(&[5, b'a'], 0), None);
        // A length with bits above `usize::BITS` must not wrap to a short length.
        let mut overflow = vec![0x80; 9];
        overflow.push(0x7e);
        overflow.push(b'a');
        assert_eq!(read_string_bytes(&overflow, 0), None);
    }

    /// Compares `read_string_bytes` with `watto::StringTable::read`, which checks UTF-8.
    fn assert_same_as_watto(buffer: &[u8], offset: usize) {
        // `watto` adds the offset and the length without a check, and that can overflow.
        let Ok(expected) = std::panic::catch_unwind(|| StringTable::read(buffer, offset).ok())
        else {
            return;
        };
        let actual = read_string_bytes(buffer, offset);
        match expected {
            Some(s) => assert_eq!(actual, Some(s.as_bytes())),
            None => {
                if let Some(bytes) = actual {
                    assert!(std::str::from_utf8(bytes).is_err());
                }
            }
        }
    }

    proptest::proptest! {
        #[test]
        fn read_string_bytes_matches_watto_on_any_bytes(
            buffer in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64),
            offset in 0usize..72,
        ) {
            assert_same_as_watto(&buffer, offset);
        }

        #[test]
        fn read_string_bytes_matches_watto_on_long_lengths(
            // Continuation bytes, mostly with a zero payload, so that the length also hits
            // the overflow edge at `usize::BITS`.
            prefix in proptest::collection::vec(
                proptest::prop_oneof![3 => proptest::strategy::Just(0x80u8), 1 => 0x80u8..=0xff],
                0..12,
            ),
            last in 0u8..0x80,
            tail in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..300),
        ) {
            let mut buffer = prefix;
            buffer.push(last);
            buffer.extend(tail);
            assert_same_as_watto(&buffer, 0);
        }

        #[test]
        fn read_string_bytes_reads_every_inserted_string(
            strings in proptest::collection::vec(".{0,200}", 1..20),
        ) {
            let mut table = watto::StringTable::new();
            let offsets: Vec<_> = strings.iter().map(|s| table.insert(s)).collect();
            let buffer = table.as_bytes();
            for (s, offset) in strings.iter().zip(offsets) {
                assert_eq!(read_string_bytes(buffer, offset), Some(s.as_bytes()));
            }
        }
    }

    #[test]
    fn lines_empty_file() {
        let source = "";
        let mut line_offsets = Vec::new();
        SourceMapCacheWriter::append_line_offsets(source, &mut line_offsets);

        let file = File {
            name: None,
            source: Some(source.as_bytes()),
            line_offsets: &line_offsets,
        };

        assert_eq!(file.line(0), Some(""));
        assert_eq!(file.line(1), None);
    }

    #[test]
    fn lines_almost_empty_file() {
        let source = "\n";
        let mut line_offsets = Vec::new();
        SourceMapCacheWriter::append_line_offsets(source, &mut line_offsets);

        let file = File {
            name: None,
            source: Some(source.as_bytes()),
            line_offsets: &line_offsets,
        };

        assert_eq!(file.line(0), Some("\n"));
        assert_eq!(file.line(1), Some(""));
        assert_eq!(file.line(2), None);
    }

    #[test]
    fn lines_several_lines() {
        let source = "a\n\nb\nc";
        let mut line_offsets = Vec::new();
        SourceMapCacheWriter::append_line_offsets(source, &mut line_offsets);

        let file = File {
            name: None,
            source: Some(source.as_bytes()),
            line_offsets: &line_offsets,
        };

        assert_eq!(file.line(0), Some("a\n"));
        assert_eq!(file.line(1), Some("\n"));
        assert_eq!(file.line(2), Some("b\n"));
        assert_eq!(file.line(3), Some("c"));
    }

    #[test]
    fn lines_several_lines_trailing_newline() {
        let source = "a\n\nb\nc\n";
        let mut line_offsets = Vec::new();
        SourceMapCacheWriter::append_line_offsets(source, &mut line_offsets);

        let file = File {
            name: None,
            source: Some(source.as_bytes()),
            line_offsets: &line_offsets,
        };

        assert_eq!(file.line(0), Some("a\n"));
        assert_eq!(file.line(1), Some("\n"));
        assert_eq!(file.line(2), Some("b\n"));
        assert_eq!(file.line(3), Some("c\n"));
        assert_eq!(file.line(4), Some(""));
    }

    #[test]
    fn unmapped_token() {
        let minified = r#""foo"; /*added by bundler*/ "bar";"#;
        let sourcemap = r#"{"version":3,"file":"test.min.js","sources":["test.js"],"sourcesContent":["\"foo\":\n\"baz\";"],"names":[],"mappings":"AAAA,M,sBACA"}"#;

        let mut buf = vec![];
        SourceMapCacheWriter::new(minified, sourcemap)
            .unwrap()
            .serialize(&mut buf)
            .unwrap();

        let cache = SourceMapCache::parse(&buf).unwrap();

        // "foo";
        let foo = cache.lookup(SourcePosition { line: 0, column: 4 }).unwrap();
        assert_eq!(foo.file_name().unwrap(), "test.js");
        assert_eq!(foo.line, 0);
        assert_eq!(foo.column, 0);

        // comment
        // this should be unmapped
        assert!(dbg!(cache.lookup(SourcePosition {
            line: 0,
            column: 17
        }))
        .is_none());

        // "bar";
        let bar = cache
            .lookup(SourcePosition {
                line: 0,
                column: 30,
            })
            .unwrap();
        assert_eq!(bar.file_name().unwrap(), "test.js");
        assert_eq!(bar.line, 1);
        assert_eq!(bar.column, 0);
    }

    #[test]
    fn line_starting_with_previous_location() {
        // `foo(1);` wrapped after the `(`, with the second line starting
        // with a token that maps to the same location as the `(`.
        let minified = "foo(\n1);";
        let sourcemap = r#"{"version":3,"file":"test.min.js","sources":["test.js"],"sourcesContent":["foo(1);"],"names":[],"mappings":"AAAA,GAAG;AAAA,CAAE"}"#;

        let mut buf = vec![];
        SourceMapCacheWriter::new(minified, sourcemap)
            .unwrap()
            .serialize(&mut buf)
            .unwrap();

        let cache = SourceMapCache::parse(&buf).unwrap();

        // `1`
        let one = cache.lookup(SourcePosition { line: 1, column: 0 }).unwrap();
        assert_eq!(one.file_name().unwrap(), "test.js");
        assert_eq!(one.line, 0);
        assert_eq!(one.column, 3);

        // `)`
        let paren = cache.lookup(SourcePosition { line: 1, column: 1 }).unwrap();
        assert_eq!(paren.file_name().unwrap(), "test.js");
        assert_eq!(paren.line, 0);
        assert_eq!(paren.column, 5);
    }
}
