pub mod convert;
pub mod lookup;
pub mod raw;

use crate::{ErrorKind, Result};

use symbolic_common::Arch;
use watto::{Pod, StringTable, align_to};

/// The serialized SymCache V9 binary format.
#[derive(Clone)]
pub struct SymCache<'data> {
    pub header: &'data raw::Header,
    pub files: &'data [raw::File],
    pub functions: &'data [raw::Function],
    pub source_locations: &'data [raw::SourceLocation],
    pub ranges: &'data [raw::Range],
    pub string_bytes: &'data [u8],
    pub variable_header: Option<&'data raw::VariableHeader>,
    pub bindings: Bindings<'data>,
    pub types: &'data [raw::Type],
    pub structure_members: &'data [raw::StructureMember],
}

/// Borrowed tables in variable header version 8.
#[derive(Clone, Default)]
pub struct Bindings<'data> {
    pub frames: &'data [raw::Frame],
    pub blocks: &'data [raw::Block],
    pub block_ranges: &'data [raw::BlockRange],
    pub variables: &'data [raw::Variable],
    pub declarations: &'data [raw::Declaration],
    pub locations: &'data [raw::Location],
    pub list_ends: &'data [u32],
    pub ranges: &'data [raw::LocationRange],
}

fn section<'data, T: Pod>(
    bytes: &mut &'data [u8],
    count: u32,
    error: ErrorKind,
) -> Result<&'data [T]> {
    let (_, aligned) = align_to(bytes, 8).ok_or(error)?;
    let (records, rest) = T::slice_from_prefix(aligned, count as usize).ok_or(error)?;
    *bytes = rest;
    Ok(records)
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
                .field("variable_frames", &vh.num_frames)
                .field("lexical_blocks", &vh.num_blocks)
                .field("variable_declarations", &vh.num_declarations)
                .field("variable_locations", &vh.num_locations)
                .field("location_ranges", &vh.num_location_ranges)
                .field("types", &vh.num_types)
                .field("structure_members", &vh.num_structure_members);
        }

        d.finish()
    }
}

impl<'data> SymCache<'data> {
    pub fn parse(buf: &'data [u8]) -> Result<Self> {
        let (header, rest) = raw::Header::ref_from_prefix(buf).ok_or(ErrorKind::InvalidHeader)?;

        let (_, rest) = align_to(rest, 8).ok_or(ErrorKind::InvalidFiles)?;
        let (files, rest) = raw::File::slice_from_prefix(rest, header.num_files as usize)
            .ok_or(ErrorKind::InvalidFiles)?;

        let (_, rest) = align_to(rest, 8).ok_or(ErrorKind::InvalidFunctions)?;
        let (functions, rest) =
            raw::Function::slice_from_prefix(rest, header.num_functions as usize)
                .ok_or(ErrorKind::InvalidFunctions)?;

        let (_, rest) = align_to(rest, 8).ok_or(ErrorKind::InvalidSourceLocations)?;
        let (source_locations, rest) =
            raw::SourceLocation::slice_from_prefix(rest, header.num_source_locations as usize)
                .ok_or(ErrorKind::InvalidSourceLocations)?;

        let (_, rest) = align_to(rest, 8).ok_or(ErrorKind::InvalidRanges)?;
        let (ranges, rest) = raw::Range::slice_from_prefix(rest, header.num_ranges as usize)
            .ok_or(ErrorKind::InvalidRanges)?;

        // The ranges section indexes into the tail of the source locations
        // section (`SymCache::lookup` relies on this relationship); reject
        // malformed caches that break it instead of wrapping around during
        // lookups.
        if ranges.len() > source_locations.len() {
            return Err(ErrorKind::InvalidRanges.into());
        }

        let (_, rest) = align_to(rest, 8).ok_or(ErrorKind::UnexpectedStringBytes {
            expected: header.string_bytes as usize,
            found: 0,
        })?;

        let (string_bytes, rest) = rest.split_at_checked(header.string_bytes as usize).ok_or(
            ErrorKind::UnexpectedStringBytes {
                expected: header.string_bytes as usize,
                found: rest.len(),
            },
        )?;

        let mut variable_header = None;
        let mut bindings = Bindings::default();
        let mut types = &[][..];
        let mut structure_members = &[][..];

        if header.variable_header == raw::VARIABLE_HEADER_VERSION {
            let (_, rest) = align_to(rest, 8).ok_or(ErrorKind::InvalidVariableHeader)?;
            let (vh, rest) = raw::VariableHeader::ref_from_prefix(rest)
                .ok_or(ErrorKind::InvalidVariableHeader)?;
            variable_header = Some(vh);

            let mut rest = rest;
            let frames = ErrorKind::InvalidFunctionVariables;
            let vars = ErrorKind::InvalidVariables;
            let locs = ErrorKind::InvalidVariableLocations;
            bindings = Bindings {
                frames: section(&mut rest, vh.num_frames, frames)?,
                blocks: section(&mut rest, vh.num_blocks, frames)?,
                block_ranges: section(&mut rest, vh.num_block_ranges, frames)?,
                variables: section(&mut rest, vh.num_variables, vars)?,
                declarations: section(&mut rest, vh.num_declarations, vars)?,
                locations: section(&mut rest, vh.num_locations, locs)?,
                list_ends: section(&mut rest, vh.num_location_lists, locs)?,
                ranges: section(&mut rest, vh.num_location_ranges, locs)?,
            };
            types = section(&mut rest, vh.num_types, ErrorKind::InvalidTypes)?;
            structure_members = section(
                &mut rest,
                vh.num_structure_members,
                ErrorKind::InvalidStructureMembers,
            )?;
        }

        Ok(Self {
            header,
            files,
            functions,
            source_locations,
            ranges,
            string_bytes,
            variable_header,
            bindings,
            types,
            structure_members,
        })
    }

    /// Resolves a string reference to the pointed-to `&str` data.
    fn get_string(&self, offset: u32) -> Option<&'data str> {
        // version >= 8 (including v9): string length prefixes are LEB128
        StringTable::read(self.string_bytes, offset as usize).ok()
    }
}
