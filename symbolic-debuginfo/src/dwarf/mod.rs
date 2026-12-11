//! Support for DWARF debugging information, common to ELF and MachO.
//! In rare cases, PE's may contain it as well.
//!
//! The central element of this module is the [`Dwarf`] trait, which is implemented by [`ElfObject`](crate::elf::ElfObject),
//! [`MachObject`](crate::macho::MachObject) and [`PeObject`](crate::pe::PeObject).
//! The dwarf debug session object can be obtained via getters on those types.

use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use fallible_iterator::FallibleIterator;
use gimli::constants::{DW_AT_abstract_origin, DW_AT_specification};
use gimli::read::{AttributeValue, Error as GimliError, Range};
use gimli::{
    AbbreviationsCacheStrategy, DebugTypeSignature, DwAt, DwarfFileType, Expression, LocListIter,
    LocationLists, Operation, SectionId, UnitSectionOffset, UnitType, constants,
};
use indexmap::IndexSet;
use thiserror::Error;

use symbolic_common::register::Register;
use symbolic_common::{AsSelf, CpuFamily, Language, Name, NameMangling, SelfCell};

use crate::base::*;
use crate::function_builder::{
    FunctionBuilder, FunctionBuilderError, FunctionBuilderErrorKind, FunctionBuilderInlinee,
};
mod types;

#[cfg(feature = "macho")]
use crate::macho::BcSymbolMap;
use crate::sourcebundle::SourceFileDescriptor;
use crate::{
    QualifiedType, Qualifiers, Type, TypeRef, Variable, VariableKind, VariableLocation,
    VariableLocationInfo,
};

/// This is a fake BcSymbolMap used when macho support is turned off since they are unfortunately
/// part of the dwarf interface
#[cfg(not(feature = "macho"))]
#[derive(Debug)]
pub struct BcSymbolMap<'d> {
    _marker: std::marker::PhantomData<&'d str>,
}

#[cfg(not(feature = "macho"))]
impl<'d> BcSymbolMap<'d> {
    pub(crate) fn resolve_opt(&self, _name: impl AsRef<[u8]>) -> Option<&str> {
        None
    }
}

#[doc(hidden)]
pub use gimli;
pub use gimli::RunTimeEndian as Endian;

type Slice<'a> = gimli::read::EndianSlice<'a, Endian>;
type RangeLists<'a> = gimli::read::RangeLists<Slice<'a>>;
type Unit<'a> = gimli::read::Unit<Slice<'a>>;
type DwarfInner<'a> = gimli::read::Dwarf<Slice<'a>>;

type Die<'d> = gimli::read::DebuggingInformationEntry<Slice<'d>, usize>;
type Attribute<'a> = gimli::read::Attribute<Slice<'a>>;
type UnitOffset = gimli::read::UnitOffset<usize>;
type DebugInfoOffset = gimli::DebugInfoOffset<usize>;
type EntriesRaw<'d, 'u> = gimli::EntriesRaw<'u, Slice<'d>>;

type UnitHeader<'a> = gimli::read::UnitHeader<Slice<'a>>;
type IncompleteLineNumberProgram<'a> = gimli::read::IncompleteLineProgram<Slice<'a>>;
type LineNumberProgramHeader<'a> = gimli::read::LineProgramHeader<Slice<'a>>;
type LineProgramFileEntry<'a> = gimli::read::FileEntry<Slice<'a>>;

/// This applies the offset to the address.
///
/// This function does not panic but would wrap around if too large or small
/// numbers are passed.
fn offset(addr: u64, offset: i64) -> u64 {
    (addr as i64).wrapping_sub(offset) as u64
}

/// The error type for [`DwarfError`].
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DwarfErrorKind {
    /// A compilation unit referenced by index does not exist.
    InvalidUnitRef(usize),

    /// A file record referenced by index does not exist.
    InvalidFileRef(u64),

    /// An inline record was encountered without an inlining parent.
    UnexpectedInline,

    /// The debug_ranges of a function are invalid.
    InvertedFunctionRange,

    /// The DWARF file is corrupted. See the cause for more information.
    CorruptedData,

    /// A resource limit was reached while operating on the DWARF file.  See the source
    /// for more details.
    ExhaustedResourceLimit,
}

impl fmt::Display for DwarfErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUnitRef(offset) => {
                write!(f, "compilation unit for offset {offset} does not exist")
            }
            Self::InvalidFileRef(id) => write!(f, "referenced file {id} does not exist"),
            Self::UnexpectedInline => write!(f, "unexpected inline function without parent"),
            Self::InvertedFunctionRange => write!(f, "function with inverted address range"),
            Self::CorruptedData => write!(f, "corrupted dwarf debug data"),
            Self::ExhaustedResourceLimit => write!(f, "exhausted resource limit"),
        }
    }
}

/// An error handling [`DWARF`](Dwarf) debugging information.
#[derive(Debug, Error)]
#[error("{kind}")]
pub struct DwarfError {
    kind: DwarfErrorKind,
    #[source]
    source: Option<Box<dyn Error + Send + Sync + 'static>>,
}

impl DwarfError {
    /// Creates a new DWARF error from a known kind of error as well as an arbitrary error
    /// payload.
    fn new<E>(kind: DwarfErrorKind, source: E) -> Self
    where
        E: Into<Box<dyn Error + Send + Sync>>,
    {
        let source = Some(source.into());
        Self { kind, source }
    }

    /// Returns the corresponding [`DwarfErrorKind`] for this error.
    pub fn kind(&self) -> DwarfErrorKind {
        self.kind
    }
}

impl From<DwarfErrorKind> for DwarfError {
    fn from(kind: DwarfErrorKind) -> Self {
        Self { kind, source: None }
    }
}

impl From<GimliError> for DwarfError {
    fn from(e: GimliError) -> Self {
        Self::new(DwarfErrorKind::CorruptedData, e)
    }
}

impl From<FunctionBuilderError> for DwarfError {
    fn from(value: FunctionBuilderError) -> Self {
        match value.kind {
            FunctionBuilderErrorKind::TooManyInlineeNestings => {
                Self::new(DwarfErrorKind::ExhaustedResourceLimit, value)
            }
        }
    }
}

/// A reference to a type in the DWARF file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DwarfTypeRef(DwarfTypeRefInner);

/// All possible representations of a DWARF type reference, which we can resolve.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum DwarfTypeRefInner {
    /// A offset into a section.
    Offset {
        /// Which section the `offset` belongs to.
        ///
        /// Must be either [`SectionId::DebugInfo`] or [`SectionId::DebugTypes`].
        section: SectionId,
        /// Offset into the section.
        offset: UnitSectionOffset,
    },
    /// A type signature.
    Signature(DebugTypeSignature),
    /// `void`, which DWARF represents as a missing `DW_AT_type`.
    Void,
}

impl DwarfTypeRef {
    /// Creates a [`DwarfTypeRef`] to `void`.
    fn void() -> Self {
        Self(DwarfTypeRefInner::Void)
    }
}

/// DWARF section information including its data.
///
/// This is returned from objects implementing the [`Dwarf`] trait.
#[derive(Clone)]
pub struct DwarfSection<'data> {
    /// Memory address of this section in virtual memory.
    pub address: u64,

    /// File offset of this section.
    pub offset: u64,

    /// Section address alignment (power of two).
    pub align: u64,

    /// Binary data of this section.
    pub data: Cow<'data, [u8]>,
}

impl fmt::Debug for DwarfSection<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DwarfSection")
            .field("address", &format_args!("{:#x}", self.address))
            .field("offset", &format_args!("{:#x}", self.offset))
            .field("align", &format_args!("{:#x}", self.align))
            .field("len()", &self.data.len())
            .finish()
    }
}

/// Provides access to DWARF debugging information independent of the container file type.
///
/// When implementing this trait, verify whether the container file type supports compressed section
/// data. If so, override the provided `section_data` method. Also, if there is a faster way to
/// check for the existence of a section without loading its data, override `has_section`.
pub trait Dwarf<'data> {
    /// Returns whether the file was compiled for a big-endian or little-endian machine.
    ///
    /// This can usually be determined by inspecting the file's headers. Sometimes, this is also
    /// given by the architecture.
    fn endianity(&self) -> Endian;

    /// Returns information and raw data of a section.
    ///
    /// The section name is given without leading punctuation, such dots or underscores. For
    /// instance, the name of the Debug Info section would be `"debug_info"`, which translates to
    /// `".debug_info"` in ELF and `"__debug_info"` in MachO.
    ///
    /// Certain containers might allow compressing section data. In this case, this function returns
    /// the compressed data. To get uncompressed data instead, use `section_data`.
    fn raw_section(&self, name: &str) -> Option<DwarfSection<'data>>;

    /// Returns information and data of a section.
    ///
    /// If the section is compressed, this decompresses on the fly and returns allocated memory.
    /// Otherwise, this should return a slice of the raw data.
    ///
    /// The section name is given without leading punctuation, such dots or underscores. For
    /// instance, the name of the Debug Info section would be `"debug_info"`, which translates to
    /// `".debug_info"` in ELF and `"__debug_info"` in MachO.
    fn section(&self, name: &str) -> Option<DwarfSection<'data>> {
        self.raw_section(name)
    }

    /// Determines whether the specified section exists.
    ///
    /// The section name is given without leading punctuation, such dots or underscores. For
    /// instance, the name of the Debug Info section would be `"debug_info"`, which translates to
    /// `".debug_info"` in ELF and `"__debug_info"` in MachO.
    fn has_section(&self, name: &str) -> bool {
        self.raw_section(name).is_some()
    }
}

/// A row in the DWARF line program.
#[derive(Debug)]
struct DwarfRow {
    address: u64,
    file_index: u64,
    line: Option<u64>,
    size: Option<u64>,
}

/// A sequence in the DWARF line program.
#[derive(Debug)]
struct DwarfSequence {
    start: u64,
    end: u64,
    rows: Vec<DwarfRow>,
}

/// Helper that prepares a DwarfLineProgram for more efficient access.
#[derive(Debug)]
struct DwarfLineProgram<'d> {
    header: LineNumberProgramHeader<'d>,
    sequences: Vec<DwarfSequence>,
}

impl<'d> DwarfLineProgram<'d> {
    fn prepare(program: IncompleteLineNumberProgram<'d>) -> Self {
        let mut sequences = Vec::new();
        let mut sequence_rows = Vec::<DwarfRow>::new();
        let mut prev_address = 0;
        let mut state_machine = program.rows();

        while let Ok(Some((_, &program_row))) = state_machine.next_row() {
            let address = program_row.address();

            // we have seen rustc emit for WASM targets a bad sequence that spans from 0 to
            // the end of the program.  https://github.com/rust-lang/rust/issues/79410
            // We want to skip these bad sequences. Unfortunately, code in .o files can legitimately
            // be located at address 0, so we incorrectly skip line sequences in that case, too.
            // See https://github.com/getsentry/symbolic/issues/471 .
            if address == 0 {
                continue;
            }

            if let Some(last_row) = sequence_rows.last_mut()
                && address >= last_row.address
            {
                last_row.size = Some(address - last_row.address);
            }

            if program_row.end_sequence() {
                // Theoretically, there could be multiple DW_LNE_end_sequence in a row. We're not
                // interested in empty sequences, so we can skip them completely.
                if !sequence_rows.is_empty() {
                    sequences.push(DwarfSequence {
                        start: sequence_rows[0].address,
                        // Take a defensive approach and ensure that `high_address` always covers
                        // the last encountered row, assuming a 1 byte instruction.
                        end: if address < prev_address {
                            prev_address + 1
                        } else {
                            address
                        },
                        rows: std::mem::take(&mut sequence_rows),
                    });
                }
                prev_address = 0;
            } else if address < prev_address {
                // The standard says:
                // "Within a sequence, addresses and operation pointers may only increase."
                // So this row is invalid, we can ignore it.
                //
                // If we wanted to handle this, we could start a new sequence
                // here, but let's wait until that is needed.
            } else {
                let file_index = program_row.file_index();
                let line = program_row.line().map(|v| v.get());
                let mut duplicate = false;
                if let Some(last_row) = sequence_rows.last_mut()
                    && last_row.address == address
                {
                    last_row.file_index = file_index;
                    last_row.line = line;
                    duplicate = true;
                }
                if !duplicate {
                    sequence_rows.push(DwarfRow {
                        address,
                        file_index,
                        line,
                        size: None,
                    });
                }
                prev_address = address;
            }
        }

        if !sequence_rows.is_empty() {
            // A sequence without an end_sequence row.
            // Let's assume the last row covered 1 byte.
            let start = sequence_rows[0].address;
            let end = prev_address + 1;
            sequences.push(DwarfSequence {
                start,
                end,
                rows: sequence_rows,
            });
        }

        // Sequences are not guaranteed to be in order.
        sequences.sort_by_key(|x| x.start);

        DwarfLineProgram {
            header: state_machine.header().clone(),
            sequences,
        }
    }

    /// Finds the first sequence which contains rows overlapping with the specified `range`.
    ///
    ///
    /// ```text
    ///       ┌─────────────────────────────────────────────────┐┌───────────────────────┐
    ///       │┌─────────────────┐┌───┐┌──────────────────────┐ ││┌─────────────────────┐│
    ///       ││Row 1            ││ 2 ││Row 3                 │ │││Row X                ││
    ///       │└─────────────────┘└───┘└──────────────────────┘ ││└─────────────────────┘│
    ///       └─────────────────────────────────────────────────┘└───────────────────────┘
    ///
    ///                             ├────────────────────────┘ Range A
    ///                             └────────────────────────┬────────┘ Range B
    /// └────────────────────────────────────────────────────┘ Range C
    /// ```
    ///
    /// Range `A` and `B` yield rows 2 and 3, range `C` yields all rows of the sequence,
    /// `1`, `2`, and `3`.
    pub fn get_rows(&self, range: &Range) -> &[DwarfRow] {
        for seq in &self.sequences {
            if seq.start >= range.end {
                // Sequences are sorted, we know that no other sequence will match.
                break;
            }
            if range.begin >= seq.end {
                continue;
            }

            let from = match seq.rows.binary_search_by_key(&range.begin, |x| x.address) {
                Ok(idx) => idx,
                // If the range begins before the sequence, we clamp it to the beginning of the
                // sequence as a range determined by the low and high pc may include a function
                // prologue which is not mapped into the addr/line matrix.
                //
                // Since the sequences are ordered by address, this can only happen if the beginning
                // of the range is not part of another sequence already.
                Err(0) => 0,
                Err(next_idx) => next_idx - 1,
            };

            let len = seq.rows[from..]
                .binary_search_by_key(&range.end, |x| x.address)
                // Similarly here, we clamp the end of the range to the end of the sequence.
                //
                // There is a potential argument to be made that a range can span multiple
                // sequences, the spec isn't entirely clear about whether this is possible.
                //
                // For the moment we haven't observed any such case.
                .unwrap_or_else(|e| e);

            return &seq.rows[from..from + len];
        }
        &[]
    }
}

/// A slim wrapper around a DWARF unit.
#[derive(Clone, Copy, Debug)]
struct UnitRef<'d, 'a> {
    info: &'a DwarfInfo<'d>,
    unit: &'a Unit<'d>,
}

impl<'d> UnitRef<'d, '_> {
    /// Resolve the binary value of an attribute.
    #[inline(always)]
    fn slice_value(&self, value: AttributeValue<Slice<'d>>) -> Option<&'d [u8]> {
        self.info
            .attr_string(self.unit, value)
            .map(|reader| reader.slice())
            .ok()
    }

    /// Resolve the actual string value of an attribute.
    #[inline(always)]
    fn string_value(&self, value: AttributeValue<Slice<'d>>) -> Option<Cow<'d, str>> {
        let slice = self.slice_value(value)?;
        Some(String::from_utf8_lossy(slice))
    }

    /// Try to return an attribute value as a location list entry iterator.
    #[inline(always)]
    fn attr_locations(
        &self,
        value: AttributeValue<Slice<'d>>,
    ) -> Result<Option<LocListIter<Slice<'d>>>, DwarfError> {
        Ok(self.info.attr_locations(self.unit, value)?)
    }

    /// Reads a referenced DIE and returns it together with its owning unit.
    fn read_reference(
        self,
        value: AttributeValue<Slice<'d>>,
    ) -> Result<Option<(Self, Die<'d>)>, DwarfError> {
        let (unit, offset) = match value {
            AttributeValue::UnitRef(offset) => (self, offset),
            AttributeValue::DebugInfoRef(offset) => self.info.find_info_unit_offset(offset)?,
            // TODO: There is probably more that can come back here.
            _ => return Ok(None),
        };

        let mut entry = Die::null();
        let mut entries = unit.unit.entries_raw(Some(offset))?;
        Ok((entries.read_entry(&mut entry)? && !entry.is_null()).then_some((unit, entry)))
    }

    /// Resolves a attribute unit ref or debug info ref to a [`DwarfTypeRef`].
    ///
    /// Returns `None` for attributes not containing a reference or unsupported references.
    fn to_type_ref(self, attr: Attribute<'d>) -> Option<DwarfTypeRef> {
        match attr.value() {
            AttributeValue::UnitRef(offset) => Some(DwarfTypeRefInner::Offset {
                section: self.unit.section(),
                offset: offset.to_unit_section_offset(self.unit),
            }),
            AttributeValue::DebugInfoRef(offset) => {
                offset
                    .to_unit_section_offset(self.unit)
                    .map(|offset| DwarfTypeRefInner::Offset {
                        section: SectionId::DebugInfo,
                        offset,
                    })
            }
            AttributeValue::DebugTypesRef(signature) => {
                Some(DwarfTypeRefInner::Signature(signature))
            }
            _ => None,
        }
        .map(DwarfTypeRef)
    }

    /// Returns the offset of this unit within its section.
    fn offset(&self) -> UnitSectionOffset {
        self.unit.header.offset()
    }

    /// Returns the source language declared in the root DIE of this compilation unit.
    fn language(&self) -> Result<Option<Language>, DwarfError> {
        let mut entries = self.unit.entries();
        let Some(root_entry) = entries.next_dfs()? else {
            return Ok(None);
        };
        let Some(AttributeValue::Language(lang)) = root_entry.attr_value(constants::DW_AT_language)
        else {
            return Ok(None);
        };
        Ok(Some(language_from_dwarf(lang)))
    }

    /// Looks up an attribute on a debugging information entry.
    ///
    /// The lookup integrates referenced DIEs by treating them as additional
    /// places to look for the same attribute.
    ///
    /// Follows attributes in `ref_attrs` in order, typically this contains
    /// [`DW_AT_abstract_origin`] and/or [`DW_AT_specification`].
    ///
    /// This is a helper which `elfutils` refers to as `dwarf_attr_integrate`.
    fn attr_integrate<T, F>(
        &self,
        die: &Die<'d>,
        ref_attrs: &[DwAt],
        mut search: F,
    ) -> Result<Option<T>, DwarfError>
    where
        F: FnMut(Self, &Die<'d>) -> Option<T>,
    {
        /// Maximum reference depth, matching the lookup limit in elfutils `dwarf_attr_integrate`.
        const MAX_ABSTRACT_ORIGIN_DEPTH: u8 = 16;

        let mut unit = *self;
        let mut entry;
        let mut current = die;

        let mut depth = 0;
        loop {
            if let Some(value) = search(unit, current) {
                break Ok(Some(value));
            }

            if depth >= MAX_ABSTRACT_ORIGIN_DEPTH {
                break Ok(None);
            }

            let reference = ref_attrs
                .iter()
                .find_map(|&name| current.attr_value(name))
                .and_then(|v| unit.read_reference(v).transpose())
                .transpose()?;

            let Some(reference) = reference else {
                break Ok(None);
            };

            (unit, entry) = reference;
            current = &entry;

            depth += 1;
        }
    }
}

/// Wrapper around a DWARF Unit.
#[derive(Debug)]
struct DwarfUnit<'d, 'a> {
    inner: UnitRef<'d, 'a>,
    bcsymbolmap: Option<&'d BcSymbolMap<'d>>,
    language: Language,
    line_program: Option<DwarfLineProgram<'d>>,
    prefer_dwarf_names: bool,
}

type Builders<'a> = Vec<(Range, FunctionBuilder<'a>)>;

struct RegularSubProgram<'a> {
    index: usize,
    depth: isize,
    builders: Vec<(Range, FunctionBuilder<'a>)>,
    variables: Variables<'a>,
    language: Language,
    frame_base: Option<FrameBase>,
}

struct InlinedSubProgram<'a> {
    depth: isize,
    relative_list_depth: isize,
    ranges: Vec<Range>,
    owning_function_idx: usize,
    variables: Variables<'a>,
    name: Name<'a>,
    call_file: FileInfo<'a>,
    call_line: u64,
    language: Language,
}

struct DeadcodeSubProgram {
    depth: isize,
}

enum InProgressSubProgram<'a> {
    Deadcode(DeadcodeSubProgram),
    Regular(RegularSubProgram<'a>),
    Inlined(InlinedSubProgram<'a>),
}

impl<'a> InProgressSubProgram<'a> {
    fn language(&self) -> Language {
        match self {
            InProgressSubProgram::Deadcode(_) => Language::Unknown,
            InProgressSubProgram::Regular(p) => p.language,
            InProgressSubProgram::Inlined(p) => p.language,
        }
    }

    fn own_builder_mut(&mut self) -> Option<&mut Builders<'a>> {
        match self {
            InProgressSubProgram::Regular(p) => Some(&mut p.builders),
            InProgressSubProgram::Inlined(_) => None,
            InProgressSubProgram::Deadcode(_) => None,
        }
    }

    /// The frame base that `DW_OP_fbreg` locations in this subprogram are relative to.
    fn frame_base(&self, function_stack: &[InProgressSubProgram<'a>]) -> Option<FrameBase> {
        let InProgressSubProgram::Regular(owner) = &function_stack[self.owning_function_idx()]
        else {
            debug_assert!(false, "the owning function is always a regular subprogram");
            return None;
        };
        owner.frame_base
    }

    fn owning_function_idx(&self) -> usize {
        match self {
            InProgressSubProgram::Deadcode(_) => 0,
            InProgressSubProgram::Regular(p) => p.index,
            InProgressSubProgram::Inlined(p) => p.owning_function_idx,
        }
    }

    fn finish(
        self,
        dwarf_unit: &DwarfUnit<'a, '_>,
        output: &mut FunctionsOutput<'_, 'a>,
        function_stack: &mut [InProgressSubProgram<'a>],
    ) -> Result<(), FunctionBuilderError> {
        match self {
            InProgressSubProgram::Deadcode(_) => Ok(()),
            InProgressSubProgram::Regular(mut p) => {
                let variables = p.variables.finish();

                for (range, builder) in p.builders.iter_mut() {
                    for variable in &variables {
                        if let Some(variable) = dwarf_unit.variable_for_range(variable, *range) {
                            builder.add_variable(variable);
                        }
                    }
                }

                let mut line_infos = IndexSet::new();
                if let Some(line_program) = &dwarf_unit.line_program {
                    for (range, builder) in p.builders.iter_mut() {
                        for row in line_program.get_rows(range) {
                            let address = offset(row.address, dwarf_unit.inner.info.address_offset);
                            let size = row.size;
                            let file = dwarf_unit.resolve_file(row.file_index).unwrap_or_default();
                            let line = row.line.unwrap_or(0);
                            builder.add_leaf_line(&mut line_infos, address, size, file, line);
                        }
                    }
                }

                for (_range, builder) in p.builders {
                    output.functions.push(builder.finish(&mut line_infos));
                }

                Ok(())
            }

            // Inlinees don't output anything directly, they just contribute to the running list
            // of function builders.
            InProgressSubProgram::Inlined(p) => {
                let parsed_variables = p.variables.finish();

                let Some(builders) = function_stack[p.owning_function_idx].own_builder_mut() else {
                    return Err(FunctionBuilderErrorKind::TooManyInlineeNestings.into());
                };
                // Create a separate inlinee for each range.
                for range in p.ranges.iter() {
                    // Find the builder for the outer function that covers this range. Usually there's only
                    // one outer range, so only one builder.
                    //
                    // We can use `partition_point` here, because builders are sorted by range and
                    // non-overlapping, see `parse_ranges`.

                    let builder_index =
                        builders.partition_point(|(outer_range, _)| outer_range.end <= range.begin);

                    let Some((outer_range, builder)) = builders.get_mut(builder_index) else {
                        continue;
                    };
                    // `partition_point` may return the next builder when `range.begin` falls into a gap between outer ranges.
                    if range.begin < outer_range.begin {
                        continue;
                    }

                    let address = offset(range.begin, dwarf_unit.inner.info.address_offset);
                    let size = range.end - range.begin;
                    let variables = parsed_variables
                        .iter()
                        .filter_map(|variable| dwarf_unit.variable_for_range(variable, *range))
                        .collect();

                    builder.add_inlinee(FunctionBuilderInlinee {
                        depth: p.relative_list_depth as u32,
                        name: p.name.clone(),
                        address,
                        size,
                        call_file: p.call_file.clone(),
                        call_line: p.call_line,
                        variables,
                    });
                }

                Ok(())
            }
        }
    }

    fn push_variable(&mut self, variable: ParsedVariable<'a>) {
        match self {
            InProgressSubProgram::Deadcode(_) => {}
            InProgressSubProgram::Regular(p) => p.variables.push(variable),
            InProgressSubProgram::Inlined(p) => p.variables.push(variable),
        }
    }

    fn depth(&self) -> isize {
        match self {
            InProgressSubProgram::Deadcode(p) => p.depth,
            InProgressSubProgram::Regular(p) => p.depth,
            InProgressSubProgram::Inlined(p) => p.depth,
        }
    }
}

impl<'d, 'a> DwarfUnit<'d, 'a> {
    /// Creates a DWARF unit from the gimli `Unit` type.
    fn from_unit(
        unit: &'a Unit<'d>,
        info: &'a DwarfInfo<'d>,
        bcsymbolmap: Option<&'d BcSymbolMap<'d>>,
    ) -> Result<Option<Self>, DwarfError> {
        let inner = UnitRef { info, unit };
        let mut entries = unit.entries();
        let entry = match entries.next_dfs()? {
            Some(entry) => entry,
            None => return Err(gimli::read::Error::MissingUnitDie.into()),
        };

        // Clang's LLD might eliminate an entire compilation unit and simply set the low_pc to zero
        // and remove all range entries to indicate that it is missing. Skip such a unit, as it does
        // not contain any code that can be executed. Special case relocatable objects, as here the
        // range information has not been written yet and all units look like this.
        if info.kind != ObjectKind::Relocatable
            && unit.low_pc == 0
            && entry.attr(constants::DW_AT_ranges).is_none()
        {
            return Ok(None);
        }

        let language = match entry.attr_value(constants::DW_AT_language) {
            Some(AttributeValue::Language(lang)) => language_from_dwarf(lang),
            _ => Language::Unknown,
        };

        let line_program = unit
            .line_program
            .as_ref()
            .map(|program| DwarfLineProgram::prepare(program.clone()));

        // The value of DW_AT_producer may be an in-place string or a
        // reference into the debug_str section. We use `string_value`
        // to resolve it correctly in either case.
        let producer = entry
            .attr_value(constants::DW_AT_producer)
            .and_then(|av| av.string_value(&info.inner.debug_str));

        // Trust the symbol table more to contain accurate mangled names. However, since Dart's name
        // mangling is lossy, we need to load the demangled name instead. Older Dart SDKs write
        // `Dart VM` as producer, newer ones `Dart <version>`.
        let prefer_dwarf_names = producer
            .as_deref()
            .is_some_and(|producer| producer.starts_with(b"Dart "));

        Ok(Some(DwarfUnit {
            inner,
            bcsymbolmap,
            language,
            line_program,
            prefer_dwarf_names,
        }))
    }

    /// The path of the compilation directory. File names are usually relative to this path.
    fn compilation_dir(&self) -> &'d [u8] {
        match self.inner.unit.comp_dir {
            Some(ref dir) => resolve_byte_name(self.bcsymbolmap, dir.slice()),
            None => &[],
        }
    }

    /// Parses the call site and range lists of this Debugging Information Entry.
    ///
    /// This method consumes the attributes of the DIE. This means that the `entries` iterator must
    /// be placed just before the attributes of the DIE. On return, the `entries` iterator is placed
    /// after the attributes, ready to read the next DIE's abbrev.
    ///
    /// The returned list of ranges only contains valid ranges (`begin < end`), no overlapping ranges,
    /// and is sorted in ascending order.
    fn parse_ranges<'r>(
        &self,
        entries: &mut EntriesRaw<'d, '_>,
        abbrev: &gimli::Abbreviation,
        range_buf: &'r mut Vec<Range>,
    ) -> Result<(&'r mut Vec<Range>, CallLocation), DwarfError> {
        range_buf.clear();

        let mut call_line = None;
        let mut call_file = None;
        let mut low_pc = None;
        let mut high_pc = None;
        let mut high_pc_rel = None;

        let kind = self.inner.info.kind;

        for spec in abbrev.attributes() {
            let attr = entries.read_attribute(*spec)?;
            match attr.name() {
                constants::DW_AT_low_pc => match attr.value() {
                    AttributeValue::Addr(addr) => low_pc = Some(addr),
                    AttributeValue::DebugAddrIndex(index) => {
                        low_pc = Some(self.inner.info.address(self.inner.unit, index)?)
                    }
                    _ => return Err(GimliError::UnsupportedAttributeForm(attr.form()).into()),
                },
                constants::DW_AT_high_pc => match attr.value() {
                    AttributeValue::Addr(addr) => high_pc = Some(addr),
                    AttributeValue::DebugAddrIndex(index) => {
                        high_pc = Some(self.inner.info.address(self.inner.unit, index)?)
                    }
                    AttributeValue::Udata(size) => high_pc_rel = Some(size),
                    _ => return Err(GimliError::UnsupportedAttributeForm(attr.form()).into()),
                },
                constants::DW_AT_call_line => match attr.value() {
                    AttributeValue::Udata(line) => call_line = Some(line),
                    _ => return Err(GimliError::UnsupportedAttributeForm(attr.form()).into()),
                },
                constants::DW_AT_call_file => match attr.value() {
                    AttributeValue::FileIndex(file) => call_file = Some(file),
                    _ => return Err(GimliError::UnsupportedAttributeForm(attr.form()).into()),
                },
                constants::DW_AT_ranges
                | constants::DW_AT_rnglists_base
                | constants::DW_AT_start_scope => {
                    match self.inner.info.attr_ranges(self.inner.unit, attr.value())? {
                        Some(mut ranges) => {
                            while let Some(range) = match ranges.next() {
                                Ok(range) => range,
                                // We have seen broken ranges for some WASM debug files generated by
                                // emscripten. They mostly manifest themselves in these errors, which
                                // are triggered by an inverted range (going high to low).
                                // See a few more examples of broken ranges here:
                                // https://github.com/emscripten-core/emscripten/issues/15552
                                Err(gimli::Error::InvalidCfiSetLoc(_)) => None,
                                Err(err) => {
                                    return Err(err.into());
                                }
                            } {
                                // A range that begins at 0 indicates code that was eliminated by
                                // the linker, see below.
                                if range.begin > 0 || kind == ObjectKind::Relocatable {
                                    range_buf.push(range);
                                }
                            }
                        }
                        None => continue,
                    }
                }
                _ => continue,
            }
        }

        let call_location = CallLocation {
            call_file,
            call_line,
        };

        if range_buf.is_empty()
            && let Some(range) = Self::convert_pc_range(low_pc, high_pc, high_pc_rel, kind)?
        {
            range_buf.push(range);
        }

        // Filter out invalid (empty and reverse) ranges.
        range_buf.retain(|range| range.end > range.begin);

        // De-duplicate ranges and merge overlapping ranges and sort them.
        //
        // 2.17.3 in the DWARF 5 spec:
        // > Bounded range entries in a range list may not overlap. There is no requirement
        // > that the entries be ordered in any particular way.
        //
        // We could remove overlapping ranges, but we'll just merge them here instead, this will also
        // remove duplicates. Since ranges are not ordered, we can also freely change the order (sorted).
        range_buf.sort_unstable();
        range_buf.dedup_by(|current, previous| {
            // Use `<` here, to not merge adjacent ranges.
            if current.begin < previous.end {
                previous.end = previous.end.max(current.end);
                true
            } else {
                false
            }
        });

        Ok((range_buf, call_location))
    }

    fn convert_pc_range(
        low_pc: Option<u64>,
        high_pc: Option<u64>,
        high_pc_rel: Option<u64>,
        kind: ObjectKind,
    ) -> Result<Option<Range>, DwarfError> {
        // To go by the logic in dwarf2read, a `low_pc` of 0 can indicate an
        // eliminated duplicate when the GNU linker is used. In relocatable
        // objects, all functions are at `0` since they have not been placed
        // yet, so we want to retain them.
        let low_pc = match low_pc {
            Some(low_pc) if low_pc != 0 || kind == ObjectKind::Relocatable => low_pc,
            _ => return Ok(None),
        };

        let high_pc = match (high_pc, high_pc_rel) {
            (Some(high_pc), _) => high_pc,
            (_, Some(high_pc_rel)) => low_pc.wrapping_add(high_pc_rel),
            _ => return Ok(None),
        };

        if low_pc == high_pc {
            // Most likely low_pc == high_pc means the DIE should be ignored.
            // https://sourceware.org/ml/gdb-patches/2011-03/msg00739.html
            return Ok(None);
        }

        if low_pc == u64::MAX || low_pc == u64::MAX - 1 {
            // Similarly, u64::MAX/u64::MAX-1 may be used to indicate deleted code.
            // See https://reviews.llvm.org/D59553
            return Ok(None);
        }

        if low_pc > high_pc {
            return Err(DwarfErrorKind::InvertedFunctionRange.into());
        }

        Ok(Some(Range {
            begin: low_pc,
            end: high_pc,
        }))
    }

    /// Resolves file information from a line program.
    fn file_info(
        &self,
        line_program: &LineNumberProgramHeader<'d>,
        file: &LineProgramFileEntry<'d>,
    ) -> FileInfo<'d> {
        FileInfo::new(
            Cow::Borrowed(resolve_byte_name(
                self.bcsymbolmap,
                file.directory(line_program)
                    .and_then(|attr| self.inner.slice_value(attr))
                    .unwrap_or_default(),
            )),
            Cow::Borrowed(resolve_byte_name(
                self.bcsymbolmap,
                self.inner.slice_value(file.path_name()).unwrap_or_default(),
            )),
        )
    }

    /// Resolves a file entry by its index.
    fn resolve_file(&self, file_id: u64) -> Option<FileInfo<'d>> {
        let line_program = &self.line_program.as_ref()?.header;

        line_program
            .file(file_id)
            .map(|file| self.file_info(line_program, file))
    }

    /// Resolves the name of a function from the symbol table.
    ///
    /// If the linker folded several functions into the one at this address, the symbol table has
    /// a symbol for each of them there. The one named like the function in the debug information
    /// is then picked, falling back to the first symbol if none matches.
    fn resolve_symbol_name(
        &self,
        address: u64,
        entry: &Die<'d>,
        language: Language,
    ) -> Option<Name<'d>> {
        let symbol_map = &self.inner.info.symbol_map;
        let mut symbol = symbol_map.lookup_exact(address)?;

        let folded = symbol_map.folded(address);
        if !folded.is_empty() {
            let dwarf_name = self
                .resolve_function_name(entry, language, self.bcsymbolmap)
                .ok()
                .flatten();
            if let Some(dwarf_name) = dwarf_name {
                let matches_dwarf = |candidate: &&Symbol<'d>| {
                    candidate.name.as_ref().is_some_and(|name| {
                        resolve_cow_name(self.bcsymbolmap, name.clone()) == dwarf_name.as_str()
                    })
                };
                if let Some(matching) = std::iter::once(symbol).chain(folded).find(matches_dwarf) {
                    symbol = matching;
                }
            }
        }

        let name = resolve_cow_name(self.bcsymbolmap, symbol.name.clone()?);
        Some(Name::new(name, NameMangling::Mangled, language))
    }

    /// Finds the nearest named DIE, preferring linkage names on that DIE.
    fn resolve_function_name(
        &self,
        entry: &Die<'d>,
        language: Language,
        bcsymbolmap: Option<&'d BcSymbolMap<'d>>,
    ) -> Result<Option<Name<'d>>, DwarfError> {
        let search = |unit, current: &Die<'d>| {
            let mut fallback_name = None;
            for &attr in current.attrs() {
                match attr.name() {
                    constants::DW_AT_linkage_name | constants::DW_AT_MIPS_linkage_name => {
                        return Some((unit, attr, NameMangling::Mangled));
                    }
                    constants::DW_AT_name => fallback_name = Some(attr),
                    _ => {}
                }
            }
            fallback_name.map(|attr| (unit, attr, NameMangling::Unmangled))
        };
        let matched = self.inner.attr_integrate(
            entry,
            &[DW_AT_abstract_origin, DW_AT_specification],
            search,
        )?;

        Ok(matched.and_then(|(unit, attr, mangling)| {
            let name = unit.string_value(attr.value())?;
            let name = resolve_cow_name(bcsymbolmap, name);
            Some(Name::new(name, mangling, language))
        }))
    }

    /// Resolves the source language for a function by following `DW_AT_abstract_origin` to the
    /// origin compilation unit when crossing unit boundaries.
    ///
    /// With LTO, the linker may create artificial compilation units whose `DW_AT_language`
    /// does not reflect the original source language (e.g., a C++ CU containing functions
    /// originally written in C). When such a CU's subprogram carries a cross-unit
    /// `DW_AT_abstract_origin`, the referenced CU's language is more authoritative.
    fn resolve_function_language(&self, entry: &Die<'d>, fallback_language: Language) -> Language {
        let follow = &[DW_AT_abstract_origin];

        let mut previous_unit = self.inner.offset();
        let language = self.inner.attr_integrate(entry, follow, |unit, _| {
            let offset = unit.offset();
            if offset == previous_unit {
                return None;
            }
            previous_unit = offset;
            unit.language().transpose()
        });

        match language {
            Ok(Some(Ok(language))) => language,
            _ => fallback_language,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn consume_subprogram_tag(
        &self,
        index: usize,
        depth: isize,
        dw_die_offset: gimli::UnitOffset<usize>,
        entries: &mut EntriesRaw<'d, '_>,
        abbrev: &gimli::Abbreviation,
        seen_ranges: &mut BTreeSet<(u64, u64)>,
        ranges: &mut Vec<Range>,
    ) -> Result<InProgressSubProgram<'d>, DwarfError> {
        self.parse_ranges(entries, abbrev, ranges)?;

        ranges.retain(|range| {
            // We have seen duplicate top-level function entries being yielded from the
            // [`DwarfFunctionIterator`], which combined with recursively walking its inlinees can
            // blow past symcache limits.
            // We suspect the reason is that the the same top-level functions might be defined in
            // different compile units. We suspect this might be caused by link-time deduplication
            // which merges templated code that is being generated multiple times in each
            // compilation unit. We make sure to detect this here, so we can avoid creating these
            // duplicates as early as possible.
            let address = offset(range.begin, self.inner.info.address_offset);
            let size = range.end - range.begin;

            seen_ranges.insert((address, size))
        });

        // Ranges can be empty for three reasons: (1) the function is a no-op and does not
        // contain any code, (2) the function did contain eliminated dead code, or (3) some
        // tooling created garbage reversed ranges which we filtered out.
        // In the dead code case, a surrogate DIE remains with `DW_AT_low_pc(0)` and empty ranges.
        // That DIE might still contain inlined functions with actual ranges - these must be skipped.
        // However, non-inlined functions may be present in this subtree, so we must still descend
        // into it.
        if ranges.is_empty() {
            return Ok(InProgressSubProgram::Deadcode(DeadcodeSubProgram { depth }));
        }

        // Resolve functions in the symbol table first. Only if there is no entry, fall back
        // to debug information only if there is no match. Sometimes, debug info contains a
        // lesser quality of symbol names.
        //
        // XXX: Maybe we should actually parse the ranges in the resolve function and always
        // look at the symbol table based on the start of the DIE range.

        let entry = self.inner.unit.entry(dw_die_offset)?;
        // With LTO the current CU may be an artificial unit with an incorrect language. Follow
        // DW_AT_abstract_origin cross-unit to find the true source language. The resolved
        // language is also propagated to all inlinees of this function.
        let language = self.resolve_function_language(&entry, self.language);

        let symbol_name = if self.prefer_dwarf_names {
            None
        } else {
            let first_range_begin = ranges.iter().map(|range| range.begin).min().unwrap();
            let function_address = offset(first_range_begin, self.inner.info.address_offset);
            self.resolve_symbol_name(function_address, &entry, language)
        };

        let name = symbol_name
            .or_else(|| {
                self.resolve_function_name(&entry, language, self.bcsymbolmap)
                    .ok()
                    .flatten()
            })
            .unwrap_or_else(|| Name::new("", NameMangling::Unmangled, language));

        // Create one function per range. In the common case there is only one range, so
        // we usually only have one function builder here.
        let builders = ranges
            .iter()
            .map(|range| {
                let address = offset(range.begin, self.inner.info.address_offset);
                let size = range.end - range.begin;
                (
                    *range,
                    FunctionBuilder::new(name.clone(), self.compilation_dir(), address, size),
                )
            })
            .collect();

        Ok(InProgressSubProgram::Regular(RegularSubProgram {
            index,
            depth,
            builders,
            variables: Variables::default(),
            language,
            frame_base: self.parse_frame_base(&entry),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn consume_inline_subprogram_tag(
        &self,
        depth: isize,
        relative_list_depth: isize,
        dw_die_offset: gimli::UnitOffset<usize>,
        owning_function_idx: usize,
        language: Language,
        entries: &mut EntriesRaw<'d, '_>,
        abbrev: &gimli::Abbreviation,
        ranges: &mut Vec<Range>,
    ) -> Result<InProgressSubProgram<'d>, DwarfError> {
        let (_, call_location) = self.parse_ranges(entries, abbrev, ranges)?;

        // Ranges can be empty for three reasons: (1) the function is a no-op and does not
        // contain any code, (2) the function did contain eliminated dead code, or (3) some
        // tooling created garbage reversed ranges which we filtered out.
        // In the dead code case, a surrogate DIE remains with `DW_AT_low_pc(0)` and empty ranges.
        // That DIE might still contain inlined functions with actual ranges - these must be skipped.
        // However, non-inlined functions may be present in this subtree, so we must still descend
        // into it.
        if ranges.is_empty() {
            return Ok(InProgressSubProgram::Deadcode(DeadcodeSubProgram { depth }));
        }
        let ranges = ranges.clone();

        let entry = self.inner.unit.entry(dw_die_offset)?;
        let language = self.resolve_function_language(&entry, language);

        // Use the language resolved for the enclosing top-level subprogram rather than
        // self.language: the inlinee's DW_AT_abstract_origin may resolve to a partial unit
        // which carries the wrong language (e.g. a C++ LTO partial unit for C code).
        let name = self
            .resolve_function_name(&entry, language, self.bcsymbolmap)
            .ok()
            .flatten()
            .unwrap_or_else(|| Name::new("", NameMangling::Unmangled, language));

        let call_file = call_location
            .call_file
            .and_then(|i| self.resolve_file(i))
            .unwrap_or_default();
        let call_line = call_location.call_line.unwrap_or(0);

        Ok(InProgressSubProgram::Inlined(InlinedSubProgram {
            depth,
            relative_list_depth,
            ranges,
            owning_function_idx,
            variables: Variables::default(),
            name,
            call_file,
            call_line,
            language,
        }))
    }

    /// Parses any DW_TAG_subprogram DIEs in the DIE subtree.
    fn parse_functions(
        &self,
        entries: &mut EntriesRaw<'d, '_>,
        output: &mut FunctionsOutput<'_, 'd>,
    ) -> Result<(), DwarfError> {
        let mut function_stack: Vec<InProgressSubProgram<'d>> = vec![];

        while !entries.is_empty() {
            let dw_die_offset = entries.next_offset();
            let next_depth = entries.next_depth();

            // Use next_depth to finish any in-progress functions that are higher on the stack.
            while let Some(last_func) = function_stack.last() {
                if last_func.depth() < next_depth {
                    break;
                }

                let last_func = function_stack.pop().expect("already checked");
                last_func.finish(self, output, &mut function_stack)?;
            }

            let Some(abbrev) = entries.read_abbreviation()? else {
                continue;
            };

            // It's possible the top function is dead-code; if so, we want to ignore anything
            // nested inside that is NOT a subprogram.
            let deadcode_top = matches!(
                function_stack.last(),
                Some(InProgressSubProgram::Deadcode(_))
            );

            match abbrev.tag() {
                // Always process a subprogram, even if we have a deadcode frame at top of stack.
                constants::DW_TAG_subprogram => {
                    let program = self.consume_subprogram_tag(
                        function_stack.len(),
                        next_depth,
                        dw_die_offset,
                        entries,
                        abbrev,
                        output.seen_ranges,
                        &mut output.range_buf,
                    )?;

                    function_stack.push(program);
                }
                // If we have a deadcode frame at the top of stack, just skip the entry.
                _ if deadcode_top => {
                    entries.skip_attributes(abbrev.attributes())?;
                }
                constants::DW_TAG_inlined_subroutine => {
                    let Some(prev_program) = function_stack.last() else {
                        entries.skip_attributes(abbrev.attributes())?;
                        continue;
                    };
                    let owning_function_idx = prev_program.owning_function_idx();
                    let language = prev_program.language();

                    let program = self.consume_inline_subprogram_tag(
                        next_depth,
                        function_stack.len() as isize - (owning_function_idx + 1) as isize,
                        dw_die_offset,
                        owning_function_idx,
                        language,
                        entries,
                        abbrev,
                        &mut output.range_buf,
                    )?;
                    function_stack.push(program);
                }
                constants::DW_TAG_variable | constants::DW_TAG_formal_parameter => {
                    let frame_base = function_stack
                        .last()
                        .and_then(|f| f.frame_base(&function_stack));
                    if let Some(variable) = self.parse_variable(entries, abbrev, frame_base)?
                        && let Some(last_function) = function_stack.last_mut()
                    {
                        last_function.push_variable(variable);
                    }
                }
                _ => {
                    entries.skip_attributes(abbrev.attributes())?;
                }
            }
        }

        while let Some(f) = function_stack.pop() {
            f.finish(self, output, &mut function_stack)?;
        }

        Ok(())
    }

    fn parse_variable(
        &self,
        entries: &mut EntriesRaw<'d, '_>,
        abbrev: &gimli::Abbreviation,
        frame_base: Option<FrameBase>,
    ) -> Result<Option<ParsedVariable<'d>>, DwarfError> {
        let mut name = None;
        let mut ty = None;
        let mut origin = None;
        let mut locations = None;
        let mut is_declaration = false;

        for &spec in abbrev.attributes() {
            let attr = entries.read_attribute(spec)?;
            match attr.name() {
                constants::DW_AT_name => {
                    name = self.inner.string_value(attr.value());
                }
                constants::DW_AT_abstract_origin | constants::DW_AT_specification => {
                    origin = Some(attr);
                }
                constants::DW_AT_declaration if attr.value() == AttributeValue::Flag(true) => {
                    // We don't care about declarations, we only care about actual definitions of
                    // the variables.
                    //
                    // No early return possible, the attributes need to be consumed fully.
                    is_declaration = true;
                }
                constants::DW_AT_location => {
                    locations = self.parse_locations(attr.value(), frame_base)?;
                }
                constants::DW_AT_type => {
                    ty = self.inner.to_type_ref(attr).map(TypeRef::from);
                }
                // No location means optimized out, so we do not store the variable for now.
                _ => {}
            }
        }

        if is_declaration {
            return Ok(None);
        }

        let origin_ref = origin.and_then(|attr| self.inner.to_type_ref(attr));

        // A concrete inlined or out-of-line instance of a variable only carries what is specific
        // to that instance, typically its location, and references the abstract instance for
        // everything else (DWARF 5, section 3.3.8.2). Likewise, a definition completing an earlier
        // declaration does not need to repeat the declaration's attributes (section 2.13.2).
        //
        // Attributes on the variable's own DIE take precedence. A reference that cannot be
        // followed only costs us this variable's name or type, like a missing attribute would;
        // it should not fail the whole unit.
        if (name.is_none() || ty.is_none())
            && let Some(origin) = origin
            && let Ok(Some((unit, entry))) = self.inner.read_reference(origin.value())
        {
            let follow = &[DW_AT_abstract_origin, DW_AT_specification];
            if name.is_none() {
                name = unit
                    .attr_integrate(&entry, follow, |unit, entry| {
                        unit.string_value(entry.attr_value(constants::DW_AT_name)?)
                    })
                    .ok()
                    .flatten();
            }
            if ty.is_none() {
                ty = unit
                    .attr_integrate(&entry, follow, |unit, entry| {
                        unit.to_type_ref(*entry.attr(constants::DW_AT_type)?)
                    })
                    .ok()
                    .flatten()
                    .map(TypeRef::from);
            }
        }

        let (Some(name), Some(locations)) = (name, locations) else {
            return Ok(None);
        };

        let kind = match abbrev.tag() {
            constants::DW_TAG_formal_parameter => VariableKind::Parameter,
            _ => VariableKind::Local,
        };

        Ok(Some(ParsedVariable {
            name,
            ty,
            kind,
            locations,
            origin: origin_ref,
        }))
    }

    fn variable_for_range(
        &self,
        variable: &ParsedVariable<'d>,
        range: Range,
    ) -> Option<Variable<'d>> {
        let mut locations = match &variable.locations {
            Locations::Single(location) => vec![VariableLocationInfo {
                address: offset(range.begin, self.inner.info.address_offset),
                size: range.end - range.begin,
                location: location.clone(),
            }],
            Locations::Many(locations) => locations
                .iter()
                .take_while(|(lr, _)| lr.begin < range.end)
                // Make sure the ranges overlap
                .filter(|(lr, _)| range.begin < lr.end)
                // Trim location range to parent range, technically not necessary, but makes
                // everything a bit nicer to look at and deal with.
                .map(|(lr, location)| {
                    let address = lr.begin.max(range.begin);
                    VariableLocationInfo {
                        address: offset(address, self.inner.info.address_offset),
                        size: lr.end.min(range.end) - address,
                        location: location.clone(),
                    }
                })
                .collect(),
        };

        if locations.is_empty() {
            return None;
        }

        locations.sort_unstable_by_key(|location| location.address);
        Some(Variable {
            name: variable.name.clone(),
            ty: variable.ty.clone(),
            kind: variable.kind,
            locations,
        })
    }

    fn parse_locations(
        &self,
        value: AttributeValue<Slice<'d>>,
        frame_base: Option<FrameBase>,
    ) -> Result<Option<Locations>, DwarfError> {
        if let AttributeValue::Exprloc(expr) = value {
            return Ok(self
                .parse_location_expression(expr, frame_base)
                .map(Locations::Single));
        }

        let mut result = Vec::new();
        let locations = self.inner.attr_locations(value)?.into_iter().flatten();
        for entry in locations {
            let entry = entry?;
            if let Some(location) = self.parse_location_expression(entry.data, frame_base) {
                result.push((entry.range, location));
            }
        }

        result.sort_unstable_by_key(|(r, _)| *r);

        Ok((!result.is_empty()).then_some(Locations::Many(result)))
    }

    /// Returns the operation of an expression that consists of exactly one operation.
    fn single_operation(&self, expr: Expression<Slice<'d>>) -> Option<Operation<Slice<'d>>> {
        let mut operations = expr.operations(self.inner.unit.encoding());

        let op = operations.next().ok()??;
        operations.next().ok()?.is_none().then_some(op)
    }

    /// Parses the `DW_AT_frame_base` of a subprogram.
    ///
    /// Only a register and the CFA are supported, as these are what most compilers emit.
    fn parse_frame_base(&self, entry: &Die<'d>) -> Option<FrameBase> {
        let AttributeValue::Exprloc(expr) = entry.attr_value(constants::DW_AT_frame_base)? else {
            return None;
        };

        match self.single_operation(expr)? {
            Operation::Register { register } => {
                Register::from_dwarf(self.inner.info.cpu_family, register.0)
                    .map(FrameBase::Register)
            }
            Operation::CallFrameCFA => Some(FrameBase::Cfa),
            _ => None,
        }
    }

    fn parse_location_expression(
        &self,
        expr: Expression<Slice<'d>>,
        frame_base: Option<FrameBase>,
    ) -> Option<VariableLocation> {
        // Currently we only support location expressions with a single op.
        match self.single_operation(expr)? {
            Operation::Register { register } => {
                Register::from_dwarf(self.inner.info.cpu_family, register.0)
                    .map(|register| VariableLocation::Register { register })
            }
            // Locations relative to an unknown or unsupported frame base are dropped.
            Operation::FrameOffset { offset } => match frame_base? {
                FrameBase::Register(register) => {
                    Some(VariableLocation::RegisterOffset { register, offset })
                }
                FrameBase::Cfa => Some(VariableLocation::CfaOffset { offset }),
            },
            Operation::RegisterOffset {
                register, offset, ..
            } => Register::from_dwarf(self.inner.info.cpu_family, register.0)
                .map(|register| VariableLocation::RegisterOffset { register, offset }),
            // Currently more operations are not supported.
            _ => None,
        }
    }

    /// Collects all functions within this compilation unit.
    fn functions(
        &self,
        seen_ranges: &mut BTreeSet<(u64, u64)>,
    ) -> Result<Vec<Function<'d>>, DwarfError> {
        let mut entries = self.inner.unit.entries_raw(None)?;
        let mut output = FunctionsOutput::with_seen_ranges(seen_ranges);
        self.parse_functions(&mut entries, &mut output)?;
        Ok(output.functions)
    }
}

/// The frame base of a subprogram, from its `DW_AT_frame_base`.
#[derive(Clone, Copy)]
enum FrameBase {
    /// The frame base is the value of a register.
    Register(Register),
    /// The frame base is the canonical frame address (CFA).
    Cfa,
}

/// A variable before its locations are restricted to a concrete range.
struct ParsedVariable<'data> {
    name: Cow<'data, str>,
    ty: Option<TypeRef>,
    kind: VariableKind,
    locations: Locations,
    /// The DIE referenced by `DW_AT_abstract_origin` or `DW_AT_specification`, if any.
    ///
    /// Variables of the same function with the same origin describe the same source variable
    /// and are merged, see [`Variables`].
    origin: Option<DwarfTypeRef>,
}

/// Return value of [`DwarfUnit::parse_locations`].
enum Locations {
    /// A single location.
    Single(VariableLocation),
    /// Many locations, dependent on the PC at runtime.
    Many(Vec<(Range, VariableLocation)>),
}

/// The variables of one function, collected while its DIEs are parsed.
///
/// GCC may describe one source variable several times within a single function, for example
/// a parameter once at the top and again inside a `DW_TAG_lexical_block` with a narrower
/// location list. All of these refer to the same abstract instance through
/// `DW_AT_abstract_origin`. Lexical blocks are not tracked, so such descriptions are collected
/// into one variable here instead of showing up as duplicates.
///
/// This must only hold the variables of a single function, inlined or not. Two inlined copies
/// of the same function share an origin but are separate frames with separate variables.
#[derive(Default)]
struct Variables<'data> {
    /// The variables, in the order in which each was first described.
    list: Vec<ParsedVariable<'data>>,
    /// The variable that describes each origin.
    ///
    /// Empty, and therefore without an allocation, for functions that have no such variables.
    by_origin: HashMap<DwarfTypeRef, OriginVariable>,
}

/// The entry of [`Variables::by_origin`].
struct OriginVariable {
    /// The index of the variable in [`Variables::list`].
    index: usize,
    /// The addresses the variable has a location for.
    ///
    /// Only tracked once the origin is described a second time, which is rare.
    covered: Option<Coverage>,
}

impl<'data> Variables<'data> {
    /// Adds a variable, or adds its locations to the variable with the same origin.
    ///
    /// The first description of a variable keeps its name, type and kind. Later descriptions
    /// only add locations for addresses that have none yet, so the earliest description wins
    /// where two of them overlap.
    fn push(&mut self, variable: ParsedVariable<'data>) {
        let Some(origin) = variable.origin.clone() else {
            self.list.push(variable);
            return;
        };

        let first = match self.by_origin.entry(origin) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                entry.insert(OriginVariable {
                    index: self.list.len(),
                    covered: None,
                });
                self.list.push(variable);
                return;
            }
        };

        // A `Single` applies to the whole enclosing function (see
        // `DwarfUnit::variable_for_range`). As the first description it already covers
        // everything, and as a later one it has no range that says where it applies, so there
        // is nothing to add.
        let (Locations::Many(locations), Locations::Many(other)) =
            (&mut self.list[first.index].locations, variable.locations)
        else {
            return;
        };

        let covered = first.covered.get_or_insert_with(|| {
            let mut covered = Coverage::default();
            for (range, _) in locations.iter() {
                covered.insert(*range, |_| {});
            }
            covered
        });

        for (range, location) in other {
            covered.insert(range, |uncovered| {
                locations.push((uncovered, location.clone()));
            });
        }
    }

    /// Returns the collected variables.
    fn finish(mut self) -> Vec<ParsedVariable<'data>> {
        for first in self.by_origin.values() {
            // Locations from later descriptions were appended, which leaves the list unsorted.
            if first.covered.is_some()
                && let Locations::Many(locations) = &mut self.list[first.index].locations
            {
                locations.sort_unstable_by_key(|(range, _)| *range);
            }
        }

        self.list
    }
}

/// A set of addresses.
///
/// The addresses are stored as ranges that neither overlap nor touch: a range that is added
/// replaces every range it reaches. Adding a range therefore visits each stored range at most
/// once before removing it, which keeps the total work at `O(n log n)` for `n` added ranges
/// regardless of how they overlap.
#[derive(Default)]
struct Coverage {
    /// Maps the begin of each range to its end.
    ranges: BTreeMap<u64, u64>,
}

impl Coverage {
    /// Adds `range` and calls `uncovered` for each part of it that was not in the set before.
    ///
    /// The parts are reported in ascending order. There is at most one more of them than
    /// ranges that were replaced.
    fn insert(&mut self, range: Range, mut uncovered: impl FnMut(Range)) {
        if range.begin >= range.end {
            return;
        }

        // The range that replaces `range` and all ranges it reaches.
        let mut joined = range;
        // Everything in `range` below this address is in the set.
        let mut cursor = range.begin;

        // The range that begins at or before `range`, if it reaches it.
        if let Some((&begin, &end)) = self.ranges.range(..=range.begin).next_back()
            && end >= range.begin
        {
            self.ranges.remove(&begin);
            joined.begin = begin;
            joined.end = joined.end.max(end);
            cursor = end;
        }

        // The ranges that begin within `range` or directly at its end.
        while let Some((&begin, &end)) = self.ranges.range(range.begin..=range.end).next() {
            self.ranges.remove(&begin);
            if begin > cursor {
                uncovered(Range {
                    begin: cursor,
                    end: begin,
                });
            }
            joined.end = joined.end.max(end);
            cursor = cursor.max(end);
        }

        if cursor < range.end {
            uncovered(Range {
                begin: cursor,
                end: range.end,
            });
        }

        self.ranges.insert(joined.begin, joined.end);
    }
}

/// The state we pass around during function parsing.
struct FunctionsOutput<'a, 'd> {
    /// The list of fully-parsed outer functions. Items are appended whenever we are done
    /// parsing an entire function.
    pub functions: Vec<Function<'d>>,
    /// A scratch buffer which avoids frequent allocations.
    pub range_buf: Vec<Range>,
    /// The set of `(address, size)` ranges of the functions we've already parsed.
    pub seen_ranges: &'a mut BTreeSet<(u64, u64)>,
}

impl<'a> FunctionsOutput<'a, '_> {
    pub fn with_seen_ranges(seen_ranges: &'a mut BTreeSet<(u64, u64)>) -> Self {
        Self {
            functions: Vec::new(),
            range_buf: Vec::new(),
            seen_ranges,
        }
    }
}

/// For returning (partial) call location information from `parse_ranges`.
#[derive(Debug, Default, Clone, Copy)]
struct CallLocation {
    pub call_file: Option<u64>,
    pub call_line: Option<u64>,
}

/// Converts a DWARF language number into our `Language` type.
fn language_from_dwarf(language: gimli::DwLang) -> Language {
    match language {
        constants::DW_LANG_C => Language::C,
        constants::DW_LANG_C11 => Language::C,
        constants::DW_LANG_C89 => Language::C,
        constants::DW_LANG_C99 => Language::C,
        constants::DW_LANG_C_plus_plus => Language::Cpp,
        constants::DW_LANG_C_plus_plus_03 => Language::Cpp,
        constants::DW_LANG_C_plus_plus_11 => Language::Cpp,
        constants::DW_LANG_C_plus_plus_14 => Language::Cpp,
        constants::DW_LANG_D => Language::D,
        constants::DW_LANG_Go => Language::Go,
        constants::DW_LANG_ObjC => Language::ObjC,
        constants::DW_LANG_ObjC_plus_plus => Language::ObjCpp,
        constants::DW_LANG_Rust => Language::Rust,
        constants::DW_LANG_Swift => Language::Swift,
        _ => Language::Unknown,
    }
}

/// Data of a specific DWARF section.
struct DwarfSectionData<'data, S> {
    data: Cow<'data, [u8]>,
    endianity: Endian,
    _ph: PhantomData<S>,
}

impl<'data, S> DwarfSectionData<'data, S>
where
    S: gimli::read::Section<Slice<'data>>,
{
    /// Loads data for this section from the object file.
    fn load<D>(dwarf: &D) -> Self
    where
        D: Dwarf<'data>,
    {
        DwarfSectionData {
            data: dwarf
                .section(&S::section_name()[1..])
                .map(|section| section.data)
                .unwrap_or_default(),
            endianity: dwarf.endianity(),
            _ph: PhantomData,
        }
    }

    /// Creates a gimli dwarf section object from the loaded data.
    fn to_gimli(&'data self) -> S {
        S::from(Slice::new(&self.data, self.endianity))
    }
}

impl<'d, S> fmt::Debug for DwarfSectionData<'d, S>
where
    S: gimli::read::Section<Slice<'d>>,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let owned = match self.data {
            Cow::Owned(_) => true,
            Cow::Borrowed(_) => false,
        };

        f.debug_struct("DwarfSectionData")
            .field("type", &S::section_name())
            .field("endianity", &self.endianity)
            .field("len()", &self.data.len())
            .field("owned()", &owned)
            .finish()
    }
}

/// All DWARF sections that are needed by `DwarfDebugSession`.
struct DwarfSections<'data> {
    debug_abbrev: DwarfSectionData<'data, gimli::read::DebugAbbrev<Slice<'data>>>,
    debug_addr: DwarfSectionData<'data, gimli::read::DebugAddr<Slice<'data>>>,
    debug_aranges: DwarfSectionData<'data, gimli::read::DebugAranges<Slice<'data>>>,
    debug_info: DwarfSectionData<'data, gimli::read::DebugInfo<Slice<'data>>>,
    debug_line: DwarfSectionData<'data, gimli::read::DebugLine<Slice<'data>>>,
    debug_line_str: DwarfSectionData<'data, gimli::read::DebugLineStr<Slice<'data>>>,
    debug_loc: DwarfSectionData<'data, gimli::read::DebugLoc<Slice<'data>>>,
    debug_loclists: DwarfSectionData<'data, gimli::read::DebugLocLists<Slice<'data>>>,
    debug_macinfo: DwarfSectionData<'data, gimli::read::DebugMacinfo<Slice<'data>>>,
    debug_macro: DwarfSectionData<'data, gimli::read::DebugMacro<Slice<'data>>>,
    debug_names: DwarfSectionData<'data, gimli::read::DebugNames<Slice<'data>>>,
    debug_ranges: DwarfSectionData<'data, gimli::read::DebugRanges<Slice<'data>>>,
    debug_rnglists: DwarfSectionData<'data, gimli::read::DebugRngLists<Slice<'data>>>,
    debug_str: DwarfSectionData<'data, gimli::read::DebugStr<Slice<'data>>>,
    debug_str_offsets: DwarfSectionData<'data, gimli::read::DebugStrOffsets<Slice<'data>>>,
    debug_types: DwarfSectionData<'data, gimli::read::DebugTypes<Slice<'data>>>,
}

impl<'data> DwarfSections<'data> {
    /// Loads all sections from a DWARF object.
    fn from_dwarf<D>(dwarf: &D) -> Self
    where
        D: Dwarf<'data>,
    {
        DwarfSections {
            debug_abbrev: DwarfSectionData::load(dwarf),
            debug_addr: DwarfSectionData::load(dwarf),
            debug_aranges: DwarfSectionData::load(dwarf),
            debug_info: DwarfSectionData::load(dwarf),
            debug_line: DwarfSectionData::load(dwarf),
            debug_line_str: DwarfSectionData::load(dwarf),
            debug_loc: DwarfSectionData::load(dwarf),
            debug_loclists: DwarfSectionData::load(dwarf),
            debug_names: DwarfSectionData::load(dwarf),
            debug_str: DwarfSectionData::load(dwarf),
            debug_str_offsets: DwarfSectionData::load(dwarf),
            debug_ranges: DwarfSectionData::load(dwarf),
            debug_rnglists: DwarfSectionData::load(dwarf),
            debug_macinfo: DwarfSectionData::load(dwarf),
            debug_macro: DwarfSectionData::load(dwarf),
            debug_types: DwarfSectionData::load(dwarf),
        }
    }
}

struct DwarfUnitTable<'data> {
    headers: Vec<UnitHeader<'data>>,
    units: Vec<OnceLock<Result<Option<Unit<'data>>, GimliError>>>,
    type_signatures: OnceLock<HashMap<DebugTypeSignature, (usize, UnitOffset)>>,
}

impl<'data> DwarfUnitTable<'data> {
    fn from_iter<I>(iter: I) -> Result<Self, DwarfError>
    where
        I: FallibleIterator<Item = UnitHeader<'data>, Error = GimliError>,
    {
        let headers = FallibleIterator::collect::<Vec<_>>(iter)?;
        let units = headers.iter().map(|_| OnceLock::new()).collect();
        Ok(Self {
            headers,
            units,
            type_signatures: Default::default(),
        })
    }

    /// Loads a compilation unit.
    fn get_unit(
        &self,
        index: usize,
        inner: &DwarfInner<'data>,
    ) -> Result<Option<&Unit<'data>>, DwarfError> {
        // Silently ignore unit references out-of-bound
        let Some(cell) = self.units.get(index) else {
            return Ok(None);
        };

        if let Some(result) = cell.get() {
            return result
                .as_ref()
                .map(Option::as_ref)
                .map_err(|error| DwarfError::from(*error));
        }

        // Parse the compilation unit from the header. This requires a top-level DIE that
        // describes the unit itself. For some older DWARF files, this DIE might be missing
        // which causes gimli to error out. We prefer to skip them silently as this simply marks
        // an empty unit for us.
        let header = self.headers[index];
        let parsed = match inner.unit(header) {
            Ok(unit) => Ok(Some(unit)),
            Err(gimli::read::Error::MissingUnitDie) => Ok(None),
            Err(error) => Err(error),
        };

        cell.get_or_init(|| parsed)
            .as_ref()
            .map(Option::as_ref)
            .map_err(|error| DwarfError::from(*error))
    }

    /// Resolves an offset into a different compilation unit.
    fn find_unit_offset(
        &self,
        offset: UnitSectionOffset,
        inner: &DwarfInner<'data>,
    ) -> Result<(&Unit<'data>, UnitOffset), DwarfError> {
        let search_result = self
            .headers
            .binary_search_by_key(&offset, UnitHeader::offset);

        let index = match search_result {
            Ok(index) => index,
            Err(0) => return Err(DwarfErrorKind::InvalidUnitRef(offset.0).into()),
            Err(next_index) => next_index - 1,
        };

        if let Some(unit) = self.get_unit(index, inner)?
            && let Some(unit_offset) = offset.to_unit_offset(unit)
        {
            return Ok((unit, unit_offset));
        }

        Err(DwarfErrorKind::InvalidUnitRef(offset.0).into())
    }

    fn find_type_signature(
        &self,
        signature: DebugTypeSignature,
        inner: &DwarfInner<'data>,
    ) -> Result<Option<(&Unit<'data>, UnitOffset)>, DwarfError> {
        let signatures = self.type_signatures.get_or_init(|| {
            self.headers
                .iter()
                .enumerate()
                .filter_map(|(index, header)| match header.type_() {
                    UnitType::Type {
                        type_signature,
                        type_offset,
                    }
                    | UnitType::SplitType {
                        type_signature,
                        type_offset,
                    } => Some((type_signature, (index, type_offset))),
                    _ => None,
                })
                .collect()
        });

        Ok(match signatures.get(&signature) {
            Some(&(index, offset)) => self.get_unit(index, inner)?.map(|unit| (unit, offset)),
            None => None,
        })
    }
}

struct DwarfInfo<'data> {
    inner: DwarfInner<'data>,
    info: DwarfUnitTable<'data>,
    types: DwarfUnitTable<'data>,
    symbol_map: SymbolMap<'data>,
    address_offset: i64,
    kind: ObjectKind,
    cpu_family: CpuFamily,
}

impl<'d> Deref for DwarfInfo<'d> {
    type Target = DwarfInner<'d>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<'d> DwarfInfo<'d> {
    /// Parses DWARF information from its raw section data.
    pub fn parse(
        sections: &'d DwarfSections<'d>,
        symbol_map: SymbolMap<'d>,
        address_offset: i64,
        kind: ObjectKind,
        cpu_family: CpuFamily,
    ) -> Result<Self, DwarfError> {
        let mut inner = gimli::read::Dwarf {
            abbreviations_cache: Default::default(),
            debug_abbrev: sections.debug_abbrev.to_gimli(),
            debug_addr: sections.debug_addr.to_gimli(),
            debug_aranges: sections.debug_aranges.to_gimli(),
            debug_info: sections.debug_info.to_gimli(),
            debug_line: sections.debug_line.to_gimli(),
            debug_line_str: sections.debug_line_str.to_gimli(),
            debug_names: sections.debug_names.to_gimli(),
            debug_str: sections.debug_str.to_gimli(),
            debug_str_offsets: sections.debug_str_offsets.to_gimli(),
            debug_types: sections.debug_types.to_gimli(),
            debug_macinfo: sections.debug_macinfo.to_gimli(),
            debug_macro: sections.debug_macro.to_gimli(),
            locations: LocationLists::new(
                sections.debug_loc.to_gimli(),
                sections.debug_loclists.to_gimli(),
            ),
            ranges: RangeLists::new(
                sections.debug_ranges.to_gimli(),
                sections.debug_rnglists.to_gimli(),
            ),
            file_type: DwarfFileType::Main,
            sup: Default::default(),
        };
        inner.populate_abbreviations_cache(AbbreviationsCacheStrategy::Duplicates);

        // Prepare random access to unit headers.
        let info = DwarfUnitTable::from_iter(inner.units())?;
        let types = DwarfUnitTable::from_iter(inner.type_units())?;

        Ok(DwarfInfo {
            inner,
            info,
            types,
            symbol_map,
            address_offset,
            kind,
            cpu_family,
        })
    }

    /// Loads a `.debug_info` compilation unit.
    fn get_info_unit(&self, index: usize) -> Result<Option<&Unit<'d>>, DwarfError> {
        self.info.get_unit(index, &self.inner)
    }

    /// Resolves an offset into a different `.debug_info` compilation unit.
    fn find_info_unit_offset(
        &self,
        offset: DebugInfoOffset,
    ) -> Result<(UnitRef<'d, '_>, UnitOffset), DwarfError> {
        self.info
            .find_unit_offset(UnitSectionOffset(offset.0), &self.inner)
            .map(|(unit, offset)| (UnitRef { unit, info: self }, offset))
    }

    /// Resolves an offset into a different `.debug_info` compilation unit.
    fn find_types_unit_offset(
        &self,
        offset: UnitSectionOffset,
    ) -> Result<(UnitRef<'d, '_>, UnitOffset), DwarfError> {
        self.types
            .find_unit_offset(offset, &self.inner)
            .map(|(unit, offset)| (UnitRef { unit, info: self }, offset))
    }

    /// Resolves a type signature to its defining type entry.
    fn find_type_signature(
        &self,
        signature: DebugTypeSignature,
    ) -> Result<Option<(UnitRef<'d, '_>, UnitOffset)>, DwarfError> {
        let res = match self.info.find_type_signature(signature, &self.inner)? {
            Some(v) => Some(v),
            None => self.types.find_type_signature(signature, &self.inner)?,
        };

        Ok(res.map(|(unit, offset)| (UnitRef { unit, info: self }, offset)))
    }

    /// Returns an iterator over all `.debug_info` compilation units.
    fn units(&'d self, bcsymbolmap: Option<&'d BcSymbolMap<'d>>) -> DwarfUnitIterator<'d> {
        DwarfUnitIterator {
            info: self,
            bcsymbolmap,
            index: 0,
        }
    }
}

impl<'slf, 'd: 'slf> AsSelf<'slf> for DwarfInfo<'d> {
    type Ref = DwarfInfo<'slf>;

    fn as_self(&'slf self) -> &'slf Self::Ref {
        unsafe { std::mem::transmute(self) }
    }
}

impl fmt::Debug for DwarfInfo<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DwarfInfo")
            .field("info", &self.info.headers)
            .field("types", &self.types.headers)
            .field("symbol_map", &self.symbol_map)
            .field("address_offset", &self.address_offset)
            .finish()
    }
}

/// An iterator over compilation units in a DWARF object.
struct DwarfUnitIterator<'s> {
    info: &'s DwarfInfo<'s>,
    bcsymbolmap: Option<&'s BcSymbolMap<'s>>,
    index: usize,
}

impl<'s> Iterator for DwarfUnitIterator<'s> {
    type Item = Result<DwarfUnit<'s, 's>, DwarfError>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.index < self.info.info.headers.len() {
            let result = self.info.get_info_unit(self.index);
            self.index += 1;

            let unit = match result {
                Ok(Some(unit)) => unit,
                Ok(None) => continue,
                Err(error) => return Some(Err(error)),
            };

            match DwarfUnit::from_unit(unit, self.info, self.bcsymbolmap) {
                Ok(Some(unit)) => return Some(Ok(unit)),
                Ok(None) => continue,
                Err(error) => return Some(Err(error)),
            }
        }

        None
    }
}

impl std::iter::FusedIterator for DwarfUnitIterator<'_> {}

/// A debugging session for DWARF debugging information.
pub struct DwarfDebugSession<'data> {
    cell: SelfCell<Box<DwarfSections<'data>>, DwarfInfo<'data>>,
    bcsymbolmap: Option<Arc<BcSymbolMap<'data>>>,
}

impl<'data> DwarfDebugSession<'data> {
    /// Parses a dwarf debugging information from the given DWARF file.
    pub fn parse<D>(
        dwarf: &D,
        symbol_map: SymbolMap<'data>,
        address_offset: i64,
        kind: ObjectKind,
        cpu_family: CpuFamily,
    ) -> Result<Self, DwarfError>
    where
        D: Dwarf<'data>,
    {
        let sections = DwarfSections::from_dwarf(dwarf);
        let cell = SelfCell::try_new(Box::new(sections), |sections| {
            DwarfInfo::parse(
                unsafe { &*sections },
                symbol_map,
                address_offset,
                kind,
                cpu_family,
            )
        })?;

        Ok(DwarfDebugSession {
            cell,
            bcsymbolmap: None,
        })
    }

    /// Loads the [`BcSymbolMap`] into this debug session.
    ///
    /// All the file and function names yielded by this debug session will be resolved using
    /// the provided symbol map.
    #[cfg(feature = "macho")]
    pub(crate) fn load_symbolmap(&mut self, symbolmap: Option<Arc<BcSymbolMap<'data>>>) {
        self.bcsymbolmap = symbolmap;
    }

    /// Returns an iterator over all source files in this debug file.
    pub fn files(&self) -> DwarfFileIterator<'_> {
        DwarfFileIterator {
            units: self.cell.get().units(self.bcsymbolmap.as_deref()),
            files: DwarfUnitFileIterator::default(),
            finished: false,
        }
    }

    /// Returns an iterator over all functions in this debug file.
    pub fn functions(&self) -> DwarfFunctionIterator<'_> {
        DwarfFunctionIterator {
            units: self.cell.get().units(self.bcsymbolmap.as_deref()),
            functions: Vec::new().into_iter(),
            seen_ranges: BTreeSet::new(),
            finished: false,
        }
    }

    /// Resolves a [`TypeRef`] in this debug file.
    ///
    /// The [`TypeRef`] must have been previously acquired from the same debug file.
    /// This is a more lenient constraint than [`DebugSession::lookup_type`] which requires the [`TypeRef`]
    /// to be acquired from the same session.
    ///
    /// See also: [`DebugSession::lookup_type`].
    pub fn lookup_type(&self, ty: &TypeRef) -> Result<Option<Type<'_>>, DwarfError> {
        /// The maximum number of adjacent type modifier entries merged into one
        /// [`QualifiedType`].
        ///
        /// Modifier chains in valid DWARF are short (e.g. `const volatile`), this limit only
        /// protects against cycles in malformed debug information.
        const MAX_MODIFIER_DEPTH: u8 = 16;

        /// Looks up a DWARF type. Adjacent modifier entries, such as `const volatile`, are merged
        /// into one [`QualifiedType`]: `qualifiers` holds the qualifiers of the modifier entries
        /// already followed, and `depth` limits how many more are followed.
        fn lookup<'d>(
            info: &DwarfInfo<'d>,
            ty: &DwarfTypeRefInner,
            qualifiers: Qualifiers,
            depth: u8,
        ) -> Result<Option<Type<'d>>, DwarfError> {
            let unit = match ty {
                DwarfTypeRefInner::Offset {
                    section: SectionId::DebugInfo,
                    offset,
                } => Some(info.find_info_unit_offset(gimli::DebugInfoOffset(offset.0))?),
                DwarfTypeRefInner::Offset {
                    section: SectionId::DebugTypes,
                    offset,
                } => Some(info.find_types_unit_offset(*offset)?),
                DwarfTypeRefInner::Signature(signature) => info.find_type_signature(*signature)?,
                DwarfTypeRefInner::Offset { .. } => None,
                // A modifier of `void` has no `DW_AT_type`, so `void` is only reached unqualified.
                DwarfTypeRefInner::Void => return Ok(Some(Type::Void)),
            };
            let Some((unit, offset)) = unit else {
                return Ok(None);
            };

            match types::parse_modifier(unit, offset)? {
                // Not a modifier and not qualified: the entry is the type itself.
                None if qualifiers.is_empty() => types::parse_type(unit, offset),
                // Not a modifier: the entry is the type that the followed modifiers qualify.
                None => Ok(Some(Type::Qualified(QualifiedType {
                    qualifiers,
                    ty: DwarfTypeRef(ty.clone()).into(),
                }))),
                // A modifier without a modified type qualifies `void`.
                Some((modifier, None)) => Ok(Some(Type::Qualified(QualifiedType {
                    qualifiers: qualifiers | modifier,
                    ty: DwarfTypeRef::void().into(),
                }))),
                // A modifier chain longer than the depth limit.
                Some(_) if depth == 0 => Ok(None),
                // Recursive case: follow the modifier and add its qualifier.
                Some((modifier, Some(DwarfTypeRef(modified)))) => {
                    lookup(info, &modified, qualifiers | modifier, depth - 1)
                }
            }
        }

        match ty.as_dwarf() {
            Some(DwarfTypeRef(ty)) => {
                lookup(self.cell.get(), ty, Qualifiers::empty(), MAX_MODIFIER_DEPTH)
            }
            None => Ok(None),
        }
    }

    /// See [`DebugSession::source_by_path`] for more information.
    pub fn source_by_path(
        &self,
        _path: &str,
    ) -> Result<Option<SourceFileDescriptor<'_>>, DwarfError> {
        Ok(None)
    }
}

impl<'session> DebugSession<'session> for DwarfDebugSession<'_> {
    type Error = DwarfError;
    type FunctionIterator = DwarfFunctionIterator<'session>;
    type FileIterator = DwarfFileIterator<'session>;

    fn functions(&'session self) -> Self::FunctionIterator {
        self.functions()
    }

    fn files(&'session self) -> Self::FileIterator {
        self.files()
    }

    fn lookup_type(&'session self, ty: &TypeRef) -> Result<Option<Type<'session>>, Self::Error> {
        self.lookup_type(ty)
    }

    fn source_by_path(&self, path: &str) -> Result<Option<SourceFileDescriptor<'_>>, Self::Error> {
        self.source_by_path(path)
    }
}

#[derive(Debug, Default)]
struct DwarfUnitFileIterator<'s> {
    unit: Option<DwarfUnit<'s, 's>>,
    index: usize,
}

impl<'s> Iterator for DwarfUnitFileIterator<'s> {
    type Item = FileEntry<'s>;

    fn next(&mut self) -> Option<Self::Item> {
        let unit = self.unit.as_ref()?;
        let line_program = unit.line_program.as_ref().map(|p| &p.header)?;
        let file = line_program.file_names().get(self.index)?;

        self.index += 1;

        Some(FileEntry::new(
            Cow::Borrowed(unit.compilation_dir()),
            unit.file_info(line_program, file),
        ))
    }
}

fn resolve_byte_name<'s>(bcsymbolmap: Option<&'s BcSymbolMap<'s>>, s: &'s [u8]) -> &'s [u8] {
    bcsymbolmap
        .and_then(|b| b.resolve_opt(s))
        .map(AsRef::as_ref)
        .unwrap_or(s)
}

fn resolve_cow_name<'s>(bcsymbolmap: Option<&'s BcSymbolMap<'s>>, s: Cow<'s, str>) -> Cow<'s, str> {
    bcsymbolmap
        .and_then(|b| b.resolve_opt(s.as_bytes()))
        .map(Cow::Borrowed)
        .unwrap_or(s)
}

/// An iterator over source files in a DWARF file.
pub struct DwarfFileIterator<'s> {
    units: DwarfUnitIterator<'s>,
    files: DwarfUnitFileIterator<'s>,
    finished: bool,
}

impl<'s> Iterator for DwarfFileIterator<'s> {
    type Item = Result<FileEntry<'s>, DwarfError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }

        loop {
            if let Some(file_entry) = self.files.next() {
                return Some(Ok(file_entry));
            }

            let unit = match self.units.next() {
                Some(Ok(unit)) => unit,
                Some(Err(error)) => return Some(Err(error)),
                None => break,
            };

            self.files = DwarfUnitFileIterator {
                unit: Some(unit),
                index: 0,
            };
        }

        self.finished = true;
        None
    }
}

/// An iterator over functions in a DWARF file.
pub struct DwarfFunctionIterator<'s> {
    units: DwarfUnitIterator<'s>,
    functions: std::vec::IntoIter<Function<'s>>,
    seen_ranges: BTreeSet<(u64, u64)>,
    finished: bool,
}

impl<'s> Iterator for DwarfFunctionIterator<'s> {
    type Item = Result<Function<'s>, DwarfError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }

        loop {
            if let Some(func) = self.functions.next() {
                return Some(Ok(func));
            }

            let unit = match self.units.next() {
                Some(Ok(unit)) => unit,
                Some(Err(error)) => return Some(Err(error)),
                None => break,
            };

            self.functions = match unit.functions(&mut self.seen_ranges) {
                Ok(functions) => functions.into_iter(),
                Err(error) => return Some(Err(error)),
            };
        }

        self.finished = true;
        None
    }
}

impl std::iter::FusedIterator for DwarfFunctionIterator<'_> {}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::macho::MachObject;

    #[cfg(feature = "macho")]
    #[test]
    fn test_loads_debug_str_offsets() {
        // File generated using dsymutil

        let data = std::fs::read("tests/fixtures/helloworld").unwrap();

        let obj = MachObject::parse(&data).unwrap();

        let sections = DwarfSections::from_dwarf(&obj);
        assert_eq!(sections.debug_str_offsets.data.len(), 48);
    }

    #[test]
    fn test_get_unit_caches_parse_failure() {
        let debug_info = [
            9, 0, 0, 0, // Unit length.
            5, 0, // DWARF version 5.
            1, // DW_UT_compile.
            8, // Address size.
            0, 0, 0, 0, // Abbreviation table offset.
            1, // Undefined abbreviation code.
        ];

        let inner = DwarfInner::load(|section| {
            let data: &[u8] = match section {
                SectionId::DebugInfo => &debug_info,
                SectionId::DebugAbbrev => &[0],
                _ => &[],
            };
            Ok::<_, GimliError>(Slice::new(data, Endian::Little))
        })
        .unwrap();

        let table = DwarfUnitTable::from_iter(inner.units()).unwrap();
        assert!(table.units[0].get().is_none());

        assert!(table.get_unit(0, &inner).is_err());

        // Assert that an error response populates the cache:
        assert!(table.units[0].get().is_some());
    }

    /// Creates a variable with a location list that has one entry per given address range.
    ///
    /// The location of every entry is `tag` bytes from the CFA, which tells the descriptions
    /// of a variable apart after merging.
    fn variable(
        name: &'static str,
        origin: Option<usize>,
        tag: i64,
        ranges: &[(u64, u64)],
    ) -> ParsedVariable<'static> {
        let locations = ranges
            .iter()
            .map(|&(begin, end)| {
                let location = VariableLocation::CfaOffset { offset: tag };
                (Range { begin, end }, location)
            })
            .collect();

        ParsedVariable {
            name: name.into(),
            ty: None,
            kind: VariableKind::Local,
            locations: Locations::Many(locations),
            origin: origin.map(|offset| {
                DwarfTypeRef(DwarfTypeRefInner::Offset {
                    section: SectionId::DebugInfo,
                    offset: UnitSectionOffset(offset),
                })
            }),
        }
    }

    /// The `(begin, end, tag)` of each location of a variable.
    type TaggedRanges = Vec<(u64, u64, i64)>;

    /// Returns the name and the locations of each variable.
    fn names_and_locations(variables: Variables<'_>) -> Vec<(String, TaggedRanges)> {
        variables
            .finish()
            .into_iter()
            .map(|variable| {
                let Locations::Many(locations) = variable.locations else {
                    panic!("expected a location list");
                };
                let locations = locations
                    .into_iter()
                    .map(|(range, location)| match location {
                        VariableLocation::CfaOffset { offset } => (range.begin, range.end, offset),
                        _ => panic!("expected a CFA offset"),
                    })
                    .collect();
                (variable.name.into_owned(), locations)
            })
            .collect()
    }

    #[test]
    fn test_coverage_insert() {
        let mut coverage = Coverage::default();
        let mut insert = |begin, end| {
            let mut uncovered = Vec::new();
            coverage.insert(Range { begin, end }, |r| uncovered.push((r.begin, r.end)));
            uncovered
        };

        assert_eq!(insert(10, 20), [(10, 20)]);
        assert_eq!(insert(30, 40), [(30, 40)]);
        // Inside an existing range, and an empty range.
        assert_eq!(insert(12, 18), []);
        assert_eq!(insert(25, 25), []);
        // Overlaps on either side.
        assert_eq!(insert(5, 15), [(5, 10)]);
        assert_eq!(insert(35, 45), [(40, 45)]);
        // Spans both ranges and the gap between them.
        assert_eq!(insert(0, 50), [(0, 5), (20, 30), (45, 50)]);
        // Everything is one range now, also for a range that only touches it.
        assert_eq!(insert(0, 50), []);
        assert_eq!(insert(50, 60), [(50, 60)]);
        assert_eq!(coverage.ranges.into_iter().collect::<Vec<_>>(), [(0, 60)]);
    }

    #[test]
    fn test_variables_same_origin() {
        let mut variables = Variables::default();
        variables.push(variable("a", Some(1), 1, &[(0, 4)]));
        variables.push(variable("shadowed", None, 2, &[(0, 4)]));
        variables.push(variable("b", Some(2), 3, &[(10, 12)]));
        // Overlaps the first `a`, which keeps its location there.
        variables.push(variable("a", Some(1), 4, &[(2, 8)]));
        // Same name but no origin, so this is a different variable.
        variables.push(variable("shadowed", None, 5, &[(4, 8)]));
        // Lies before the first `b`.
        variables.push(variable("b", Some(2), 6, &[(0, 4)]));
        // Only the part that neither of the earlier `a` covers is left.
        variables.push(variable("a", Some(1), 7, &[(0, 10)]));

        assert_eq!(
            names_and_locations(variables),
            [
                ("a".to_owned(), vec![(0, 4, 1), (4, 8, 4), (8, 10, 7)]),
                ("shadowed".to_owned(), vec![(0, 4, 2)]),
                ("b".to_owned(), vec![(0, 4, 6), (10, 12, 3)]),
                ("shadowed".to_owned(), vec![(4, 8, 5)]),
            ]
        );
    }

    #[test]
    fn test_variables_same_origin_overlapping_list() {
        // The first description has a gap after each of its 100 entries. Each of the 100
        // entries of the second one spans all of them, but a gap can only be filled once.
        let gapped: Vec<_> = (0..100).map(|i| (i * 4, i * 4 + 2)).collect();
        let spanning = vec![(0, 400); 100];

        let mut variables = Variables::default();
        variables.push(variable("a", Some(1), 1, &gapped));
        variables.push(variable("a", Some(1), 2, &spanning));

        let merged = names_and_locations(variables);
        let (_, locations) = &merged[0];
        assert_eq!(locations.len(), 200);
        assert_eq!(locations[..3], [(0, 2, 1), (2, 4, 2), (4, 6, 1)]);
    }

    #[test]
    fn test_variables_same_origin_single_location() {
        let single = |origin| ParsedVariable {
            locations: Locations::Single(VariableLocation::CfaOffset { offset: 0 }),
            ..variable("a", Some(origin), 0, &[])
        };

        let mut variables = Variables::default();
        variables.push(single(1));
        variables.push(variable("a", Some(1), 1, &[(0, 4)]));
        variables.push(variable("a", Some(2), 2, &[(0, 4)]));
        variables.push(single(2));

        let variables = variables.finish();
        assert_eq!(variables.len(), 2);
        assert!(matches!(variables[0].locations, Locations::Single(_)));
        assert!(matches!(&variables[1].locations, Locations::Many(l) if l.len() == 1));
    }
}
