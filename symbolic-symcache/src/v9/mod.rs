pub mod convert;
pub mod lookup;
pub mod raw;
pub mod sparse;

use symbolic_common::Arch;
use watto::StringTable;

use crate::utils::Reader;
use crate::{ErrorKind, Result};

/// The serialized SymCache V9 binary format.
#[derive(Clone)]
pub struct SymCache<'data> {
    pub header: &'data raw::Header,
    pub files: &'data [raw::File],
    pub functions: &'data [raw::Function],
    pub source_locations: &'data [raw::SourceLocation],
    pub ranges: sparse::IndexReader<'data, raw::Range>,
    pub string_bytes: &'data [u8],
    pub variable_header: Option<&'data raw::VariableHeader>,
    pub function_variables: &'data [raw::FunctionVariables],
    pub variables: &'data [raw::Variable],
    pub variable_locations: &'data [raw::VariableLocationInfo],
    pub types: &'data [raw::Type],
    pub structure_members: &'data [raw::StructureMember],
}

impl std::fmt::Debug for SymCache<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("SymCache");
        d.field("version", &9)
            .field("debug_id", &self.header.debug_id)
            .field("arch", &Arch::from_u32(self.header.arch))
            .field("files", &self.header.num_files)
            .field("functions", &self.header.num_functions)
            .field("source_locations", &self.header.num_source_locations)
            .field("ranges", &self.header.num_ranges)
            .field("string_bytes", &self.header.string_bytes);

        if let Some(vh) = self.variable_header {
            d.field("variables", &vh.num_variables)
                .field("variable_locations", &vh.num_variable_locations)
                .field("types", &vh.num_types)
                .field("structure_members", &vh.num_structure_members);
        }

        d.finish()
    }
}

impl<'data> SymCache<'data> {
    pub fn parse(reader: &mut Reader<'data>) -> Result<Self> {
        let header = reader
            .read::<raw::Header>()
            .ok_or(ErrorKind::InvalidHeader)?;
        let files = reader
            .read_slice_aligned(8, header.num_files)
            .ok_or(ErrorKind::InvalidFiles)?;
        let functions = reader
            .read_slice_aligned(8, header.num_functions)
            .ok_or(ErrorKind::InvalidFunctions)?;
        let source_locations = reader
            .read_slice_aligned(8, header.num_source_locations)
            .ok_or(ErrorKind::InvalidSourceLocations)?;

        // The ranges section indexes into the tail of the source locations
        // section (`SymCache::lookup` relies on this relationship); reject
        // malformed caches that break it instead of wrapping around during
        // lookups.
        if header.num_ranges > header.num_source_locations {
            return Err(ErrorKind::InvalidRanges.into());
        }

        let ranges = match header.range_sparse_index {
            0 => sparse::Index::disabled(),
            _ => sparse::Index::enabled(),
        }
        .read(reader, header.num_ranges as usize)
        .ok_or(ErrorKind::InvalidRanges)?;

        let expected = header.string_bytes as usize;
        reader
            .align_to(8)
            .ok_or(ErrorKind::UnexpectedStringBytes { expected, found: 0 })?;
        let string_bytes =
            reader
                .read_slice(expected)
                .ok_or_else(|| ErrorKind::UnexpectedStringBytes {
                    expected,
                    found: reader.len() - reader.position(),
                })?;

        let mut cache = Self {
            header,
            files,
            functions,
            source_locations,
            ranges,
            string_bytes,
            variable_header: None,
            function_variables: &[],
            variables: &[],
            variable_locations: &[],
            types: &[],
            structure_members: &[],
        };

        // Due to compatibility reasons the sparse index is separately stored from the actual data,
        // in V10 this should be corrected and keys + sparse index should live in a single byte
        // slice.
        cache.ranges = ranges.with_index(reader).ok_or(ErrorKind::InvalidRanges)?;

        if header.variable_header == raw::VARIABLE_HEADER_VERSION {
            reader.align_to(8).ok_or(ErrorKind::InvalidVariableHeader)?;
            let vh = reader
                .read::<raw::VariableHeader>()
                .ok_or(ErrorKind::InvalidVariableHeader)?;
            cache.variable_header = Some(vh);
            cache.function_variables = reader
                .read_slice_aligned(8, header.num_functions)
                .ok_or(ErrorKind::InvalidFunctionVariables)?;
            cache.variables = reader
                .read_slice_aligned(8, vh.num_variables)
                .ok_or(ErrorKind::InvalidVariables)?;
            cache.variable_locations = reader
                .read_slice_aligned(8, vh.num_variable_locations)
                .ok_or(ErrorKind::InvalidVariableLocations)?;
            cache.types = reader
                .read_slice_aligned(8, vh.num_types)
                .ok_or(ErrorKind::InvalidTypes)?;
            cache.structure_members = reader
                .read_slice_aligned(8, vh.num_structure_members)
                .ok_or(ErrorKind::InvalidStructureMembers)?;
        }

        Ok(cache)
    }

    /// Resolves a string reference to the pointed-to `&str` data.
    fn get_string(&self, offset: u32) -> Option<&'data str> {
        // version >= 8 (including v9): string length prefixes are LEB128
        StringTable::read(self.string_bytes, offset as usize).ok()
    }
}
