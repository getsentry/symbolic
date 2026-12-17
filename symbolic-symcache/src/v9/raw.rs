//! The raw SymCache V9 binary file format internals.
//!
//! V9 adds source server information support to the File structure.

use std::fmt;

use watto::Pod;

use symbolic_common::DebugId;

/// The current [`Header::variable_header`] version.
///
/// On a version mismatch, the sections referenced in the [`VariableHeader`] must not be parsed.
pub const VARIABLE_HEADER_VERSION: u16 = 8;

/// This [`SourceLocation`] is a sentinel value that says that no source location is present here.
/// This is used to push an "end" range that does not resolve to a valid source location.
/// Otherwise, the ranges would implicitly extend to infinity.
pub const NO_SOURCE_LOCATION: SourceLocation = SourceLocation {
    file_idx: u32::MAX,
    line: u32::MAX,
    function_idx: u32::MAX,
    inlined_into_idx: u32::MAX,
};

/// The header of a symcache file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[repr(C)]
pub struct Header {
    /// Debug identifier of the object file.
    pub debug_id: DebugId,
    /// CPU architecture of the object file.
    ///
    /// This cannot be [`symbolic_common::Arch`] because
    /// not every bit pattern is valid for that type.
    pub arch: u32,
    /// Number of included [`File`]s.
    pub num_files: u32,
    /// Number of included [`Function`]s.
    pub num_functions: u32,
    /// Number of included [`SourceLocation`]s.
    pub num_source_locations: u32,
    /// Number of included [`Range`]s.
    pub num_ranges: u32,
    /// Total number of bytes used for string data.
    pub string_bytes: u32,

    /// Version of the optional [`VariableHeader`].
    ///
    /// If the version is `0` there is no variable header. This allows incompatible changes
    /// to variable and type information in a symcache without requiring a new symcache version.
    ///
    /// Once the format is stable, the variable header will no longer be optional in symcache
    /// version 10.
    pub variable_header: u16,

    /// Some reserved space in the header for future extensions that would not require a
    /// completely new parsing method.
    pub _reserved: [u8; 14],
}

/// Optional header appended to the [`Header`] if the symcache contains variable information.
#[derive(Debug, Clone, PartialEq, Eq)]
#[repr(C)]
pub struct VariableHeader {
    pub num_frames: u32,
    pub num_blocks: u32,
    pub num_block_ranges: u32,
    pub num_variables: u32,
    pub num_declarations: u32,
    pub num_locations: u32,
    pub num_location_lists: u32,
    pub num_location_ranges: u32,
    /// Number of included [`Type`]'s.
    pub num_types: u32,
    /// Number of included [`StructureMember`] records, including base classes.
    pub num_structure_members: u32,
}

/// Serialized Function metadata in the SymCache.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct Function {
    /// The functions name (reference to a [`String`]).
    pub name_offset: u32,
    /// The compilation directory (reference to a [`String`]).
    ///
    /// This is retained for binary compatibility; all path information
    /// is contained in [`File`].
    pub _comp_dir_offset: u32,
    /// The first address covered by this function.
    pub entry_pc: u32,
    /// The language of the function.
    pub lang: u32,
}

/// Serialized File in the SymCache (V9 format with revision support).
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct File {
    /// The optional compilation directory prefix (reference to a [`String`]).
    pub comp_dir_offset: u32,
    /// The optional directory prefix (reference to a [`String`]).
    pub directory_offset: u32,
    /// The file path (reference to a [`String`]).
    pub name_offset: u32,
    /// The optional base name on the source server (reference to a [`String`]).
    ///
    /// This field was added in version 9.
    pub srcsrv_name_offset: u32,
    /// The optional path to the file on the source server (reference to a [`String`]).
    ///
    /// This field was added in version 9.
    pub srcsrv_dir_offset: u32,
    /// The optional VCS revision (reference to a [`String`]).
    ///
    /// This field was added in version 9.
    pub srcsrv_revision_offset: u32,
}

/// A location in a source file, comprising a file, a line, a function, and
/// the index of the source location this was inlined into, if any.
///
/// Note that each time a function is inlined, as well as the non-inlined
/// version of the function, is represented by a distinct `SourceLocation`.
/// These `SourceLocation`s will all point to the same file, line, and function,
/// but have different inline information.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct SourceLocation {
    /// The optional source file (reference to a [`File`]).
    pub file_idx: u32,
    /// The line number.
    pub line: u32,
    /// The function (reference to a [`Function`]).
    pub function_idx: u32,
    /// The caller source location in case this location was inlined
    /// (reference to another [`SourceLocation`]).
    pub inlined_into_idx: u32,
}

/// A representation of a code range in the SymCache.
///
/// We only save the start address, the end is implicitly given
/// by the next range's start.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct Range(pub u32);

/// A concrete function instance with bindings. Sorted by (function, caller, start).
/// The caller is a call-site SourceLocation index, or MAX for a physical frame.
/// Repeated instances at the same call site are distinguished by PC.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct Frame {
    pub function_idx: u32,
    pub inlined_into_idx: u32,
    pub start: u32,
    pub end: u32,
    pub first_variable: u32,
    pub end_variable: u32,
}

/// A run of bindings whose visibility is narrower than their frame.
/// Block ranges are stored consecutively. The preceding end (or zero)
/// gives the start. Nested blocks already include their parents' constraints.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct Block {
    pub first_variable: u32,
    pub end_variable: u32,
    pub end_range: u32,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct BlockRange {
    pub start: u32,
    pub end: u32,
}

/// One binding. The high bit of declaration distinguishes locals from parameters.
/// The high bit of location selects an explicit location list instead of a
/// descriptor valid across the whole active block or frame.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct Variable {
    pub declaration: u32,
    pub location: u32,
}

impl Variable {
    pub const LOCAL: u32 = 1 << 31;
    pub const LIST: u32 = 1 << 31;
}

/// Static metadata shared across inline copies and unrelated identical bindings.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct Declaration {
    pub name_offset: u32,
    pub type_idx: u32,
}

/// Interned expression, independent of its live ranges.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct Location {
    pub offset: i32,
    pub register: u16,
    pub kind: u8,
    pub _reserved: u8,
}

impl Location {
    pub const REGISTER: u8 = 0;
    pub const CFA_OFFSET: u8 = 1;
    pub const REGISTER_OFFSET: u8 = 2;
}

/// Half-open ranges may overlap. Lists are sorted by start and indexed by
/// cumulative end offsets in a separate u32 slice.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct LocationRange {
    pub start: u32,
    pub end: u32,
    pub location_idx: u32,
}

/// A representation of a primitive type.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct PrimitiveType {
    /// The type name (reference to a [`String`]).
    pub name_offset: u32,
    /// The size of the type in memory.
    pub size: Size,
    /// The meaningful value range within the primitive's storage.
    pub value_bits: ValueBits,
    /// The encoding of the type.
    pub encoding: u8,
    /// Padding.
    pub _reserved: [u8; 3],
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct ValueBits {
    /// The actual size of the value in bits.
    pub size: u16,
    /// The bit offset of the value from the beginning of the storage.
    pub offset: u16,
}

/// A representation of a pointer type.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct PointerType {
    /// The type this pointer points to (reference to a [`Type`]).
    ///
    /// [`Type::UNKNOWN`] indicates that the referenced type is unknown.
    pub pointee_idx: u32,
    /// The size/width of the pointer.
    pub size: Size,
    /// Padding.
    pub _reserved: [u8; 8],
}

/// A representation of a `typedef`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct TypeDefType {
    /// The `typedef` name (reference to a [`String`]).
    pub name_offset: u32,
    /// The type this pointer points to (reference to a [`Type`]).
    ///
    /// [`Type::UNKNOWN`] indicates that the referenced type is unknown.
    pub ty_idx: u32,
    /// Padding.
    pub _reserved: [u8; 8],
}

/// A representation of a structure type.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct StructureType {
    /// The optional structure name (reference to a [`String`]).
    pub name_offset: u32,
    /// The size in bytes, or [`u32::MAX`] if unknown.
    pub size: Size,
    /// The first member (reference to a [`StructureMember`]).
    ///
    /// Base classes of a structure are also serialized as a member. The order of serialization is
    /// base classes, then members. The total amount of entries is the sum of [`Self::num_base_classes`]
    /// + [`Self::num_members`].
    pub member_idx: u32,
    /// The number of data members in the structure.
    pub num_members: u16,
    /// The number of base classes in the structure.
    pub num_base_classes: u16,
}

/// A representation of a qualified type, such as `const int`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct QualifiedType {
    /// The qualified type (reference to a [`Type`]).
    ///
    /// [`Type::UNKNOWN`] indicates that the referenced type is unknown.
    pub ty_idx: u32,
    /// The bits of [`Qualifiers`](symbolic_debuginfo::Qualifiers).
    pub qualifiers: u8,
    /// Padding.
    pub _reserved: [u8; 11],
}

/// A representation of `void`.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct VoidType {
    /// Padding.
    pub _reserved: [u8; 16],
}

/// A representation of a structure member or base class.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(C)]
pub struct StructureMember {
    /// The optional member name (reference to a [`String`]).
    pub name_offset: u32,
    /// The member or base class type (reference to a [`Type`]).
    pub type_idx: u32,
    /// The offset from the beginning of the structure, packed into the low 31 bits.
    ///
    /// The top bit is set for bit offsets and clear for byte offsets.
    pub offset: Size,
    /// The size of this member's storage.
    ///
    /// If specified, this overrides the default size for the member's type.
    pub size: Size,
}

pub mod ty {
    use super::*;

    crate::utils::tagged_union! {
        primitive: PrimitiveType,
        pointer: PointerType,
        typedef: TypeDefType,
        structure: StructureType,
        void: VoidType,
        qualified: QualifiedType,
    }
}

/// A representation of a type.
#[derive(Clone)]
#[repr(C)]
pub struct Type {
    /// The concrete type.
    pub ty: ty::Impl,
    /// Discriminator for [`Self::ty`].
    pub kind: u8,
    pub _reserved: [u8; 3],
}

impl Type {
    /// Sentinel value for a [`Type`] index indicating that the type is unknown.
    pub const UNKNOWN: u32 = u32::MAX;

    pub fn as_enum(&self) -> Option<ty::Enum> {
        self.ty.into_enum(self.kind)
    }
}

impl<T: Into<ty::Enum>> From<T> for Type {
    fn from(t: T) -> Self {
        let (kind, ty) = t.into().into_impl();
        Self {
            kind,
            ty,
            _reserved: [0; _],
        }
    }
}

impl fmt::Debug for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.ty.tagged(self.kind).fmt(f)
    }
}

impl PartialEq for Type {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            kind,
            ty,
            _reserved,
        } = other;

        self.ty.tagged(self.kind) == ty.tagged(*kind) && self._reserved == *_reserved
    }
}

impl Eq for Type {}

impl std::hash::Hash for Type {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.ty.tagged(self.kind).hash(state)
    }
}

/// A [`symbolic_debuginfo::Size`] packed into a `u32`.
///
/// The packed representation uses:
///  - The top bit is used to indicate [`symbolic_debuginfo::Size::Bits`].
///  - `u32::MAX` to indicate missing or overflow.
///
/// See: [`convert`](super::convert) for the conversions.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[repr(transparent)]
pub struct Size(pub u32);

unsafe impl Pod for Header {}
unsafe impl Pod for VariableHeader {}
unsafe impl Pod for Function {}
unsafe impl Pod for Frame {}
unsafe impl Pod for Block {}
unsafe impl Pod for BlockRange {}
unsafe impl Pod for File {}
unsafe impl Pod for SourceLocation {}
unsafe impl Pod for Range {}
unsafe impl Pod for Variable {}
unsafe impl Pod for Declaration {}
unsafe impl Pod for Location {}
unsafe impl Pod for LocationRange {}
unsafe impl Pod for Type {}
unsafe impl Pod for PrimitiveType {}
unsafe impl Pod for PointerType {}
unsafe impl Pod for TypeDefType {}
unsafe impl Pod for StructureType {}
unsafe impl Pod for VoidType {}
unsafe impl Pod for QualifiedType {}
unsafe impl Pod for StructureMember {}
unsafe impl Pod for Size {}
unsafe impl Pod for ValueBits {}

#[cfg(test)]
mod tests {
    use std::mem;

    use super::*;

    #[test]
    fn test_sizeof() {
        assert_eq!(mem::size_of::<Header>(), 72);
        assert_eq!(mem::align_of::<Header>(), 4);

        assert_eq!(mem::size_of::<Function>(), 16);
        assert_eq!(mem::align_of::<Function>(), 4);

        // File (version 9 format): 24 bytes with srcsrv name + srcsrv dir + revision
        assert_eq!(mem::size_of::<File>(), 24);
        assert_eq!(mem::align_of::<File>(), 4);

        assert_eq!(mem::size_of::<SourceLocation>(), 16);
        assert_eq!(mem::align_of::<SourceLocation>(), 4);

        assert_eq!(mem::size_of::<Range>(), 4);
        assert_eq!(mem::align_of::<Range>(), 4);

        assert_eq!(mem::size_of::<VariableHeader>(), 40);
        assert_eq!(mem::size_of::<Frame>(), 24);
        assert_eq!(mem::size_of::<Block>(), 12);
        assert_eq!(mem::size_of::<BlockRange>(), 8);
        assert_eq!(mem::size_of::<Variable>(), 8);
        assert_eq!(mem::size_of::<Declaration>(), 8);
        assert_eq!(mem::size_of::<Location>(), 8);
        assert_eq!(mem::size_of::<LocationRange>(), 12);

        assert_eq!(mem::size_of::<Type>(), 20);
        assert_eq!(mem::align_of::<Type>(), 4);

        assert_eq!(mem::size_of::<StructureType>(), 16);
        assert_eq!(mem::align_of::<StructureType>(), 4);

        assert_eq!(mem::size_of::<StructureMember>(), 16);
        assert_eq!(mem::align_of::<StructureMember>(), 4);
    }

    #[test]
    fn test_header_arch_from_bytes() {
        // Create an array of `u32`s and later transmute it to a slice of `u8`.
        // This is to get a `u8` slice which is 4-byte aligned.
        let mut nums = [0u32; size_of::<Header>() / 4];
        // There are 32B, or 8 `u32`, before `arch` in the header.
        nums[8] = 17;
        let ptr = &raw const nums as *const u8;
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(ptr, size_of::<Header>()) };

        let _arch = Header::ref_from_bytes(bytes).unwrap().arch;
    }
}
