use std::{borrow::Cow, fmt, ops::Range, sync::Arc};

use symbolic_common::register::Register;

/// A type reference.
///
/// Links a variable to a concrete type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypeRef(NativeTypeRef);

impl TypeRef {
    /// Creates a new generic [`TypeRef`] from a number.
    ///
    /// This can be useful to create synthetic type refs for testing.
    pub fn generic(id: u64) -> Self {
        TypeRef(NativeTypeRef::Generic(id))
    }

    #[cfg(feature = "dwarf")]
    pub(crate) fn as_dwarf(&self) -> Option<&crate::dwarf::DwarfTypeRef> {
        match &self.0 {
            NativeTypeRef::Dwarf(dwarf) => Some(dwarf),
            _ => None,
        }
    }

    #[cfg(feature = "ms")]
    pub(crate) fn as_pdb(&self) -> Option<&crate::pdb::PdbTypeRef> {
        match &self.0 {
            NativeTypeRef::Pdb(pdb) => Some(pdb),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum NativeTypeRef {
    Generic(u64),
    #[cfg(feature = "dwarf")]
    Dwarf(crate::dwarf::DwarfTypeRef),
    #[cfg(feature = "ms")]
    Pdb(crate::pdb::PdbTypeRef),
}

#[cfg(feature = "dwarf")]
impl From<crate::dwarf::DwarfTypeRef> for TypeRef {
    fn from(value: crate::dwarf::DwarfTypeRef) -> Self {
        Self(NativeTypeRef::Dwarf(value))
    }
}

#[cfg(feature = "ms")]
impl From<crate::pdb::PdbTypeRef> for TypeRef {
    fn from(value: crate::pdb::PdbTypeRef) -> Self {
        Self(NativeTypeRef::Pdb(value))
    }
}

/// A concrete type.
#[derive(Debug, Clone)]
pub enum Type<'data> {
    /// `void`.
    Void,
    /// A primitive type.
    Primitive(PrimitiveType<'data>),
    /// A pointer type.
    Pointer(PointerType),
    /// A type that is defined in the terms of another type.
    TypeDef(TypeDefType<'data>),
    /// A structure type.
    StructureType(StructureType<'data>),
    /// A type with qualifiers, such as `const`, applied to it.
    Qualified(QualifiedType),
}

bitflags::bitflags! {
    /// Type qualifiers, such as `const` or `volatile`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Qualifiers: u8 {
        /// The `const` qualifier.
        const CONST = 1 << 0;
        /// The `volatile` qualifier.
        const VOLATILE = 1 << 1;
        /// The `restrict` qualifier.
        const RESTRICT = 1 << 2;
    }
}

/// Formats the qualifiers as their C keywords separated by spaces, in the order `const`,
/// `volatile`, `restrict`. No qualifiers format as an empty string.
///
/// ```
/// use symbolic_debuginfo::Qualifiers;
///
/// assert_eq!((Qualifiers::RESTRICT | Qualifiers::CONST).to_string(), "const restrict");
/// assert_eq!(Qualifiers::empty().to_string(), "");
/// ```
impl fmt::Display for Qualifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keywords = [
            (Self::CONST, "const"),
            (Self::VOLATILE, "volatile"),
            (Self::RESTRICT, "restrict"),
        ]
        .into_iter()
        .filter(|(qualifier, _)| self.contains(*qualifier))
        .map(|(_, keyword)| keyword)
        .collect::<Vec<_>>()
        .join(" ");

        f.write_str(&keywords)
    }
}

/// A type with qualifiers, such as `const` or `volatile`, applied to it.
///
/// All qualifiers applied directly to a type are merged into a single [`QualifiedType`], so
/// [`ty`](Self::ty) never refers to another [`Type::Qualified`].
#[derive(Debug, Clone)]
pub struct QualifiedType {
    /// The qualifiers applied to [`ty`](Self::ty).
    pub qualifiers: Qualifiers,
    /// The qualified type.
    pub ty: TypeRef,
}

impl<'data> From<PrimitiveType<'data>> for Type<'data> {
    fn from(value: PrimitiveType<'data>) -> Self {
        Self::Primitive(value)
    }
}

impl<'data> From<PointerType> for Type<'data> {
    fn from(value: PointerType) -> Self {
        Self::Pointer(value)
    }
}

impl<'data> From<TypeDefType<'data>> for Type<'data> {
    fn from(value: TypeDefType<'data>) -> Self {
        Self::TypeDef(value)
    }
}

impl<'data> From<StructureType<'data>> for Type<'data> {
    fn from(value: StructureType<'data>) -> Self {
        Self::StructureType(value)
    }
}

impl<'data> From<QualifiedType> for Type<'data> {
    fn from(value: QualifiedType) -> Self {
        Self::Qualified(value)
    }
}

/// A primitive type.
///
/// A primitive type does not link to other types and contains a concrete value, this class contains
/// integers, floats, booleans, chars, etc.
#[derive(Debug, Clone)]
pub struct PrimitiveType<'data> {
    /// The name of the type.
    ///
    /// In rare cases the name may not be available.
    pub name: Option<Cow<'data, str>>,
    /// An optional encoding of the type.
    ///
    /// The encoding gives additional information how the value of the type is to be interpreted.
    pub encoding: Option<PrimitiveTypeEncoding>,
    /// The size of the primitive type's storage.
    pub size: Size,
    /// The meaningful value range within the primitive type's storage.
    pub value_bits: Option<ValueBits>,
}

/// An encoding for a [`PrimitiveType`].
///
/// The encoding provides supplementary information how to interpret the value of a primitive type.
#[derive(Debug, Copy, Clone)]
pub enum PrimitiveTypeEncoding {
    /// The value is a boolean.
    Boolean,
    /// The value is an address.
    Address,
    /// The value is a signed integer.
    SignedInt,
    /// The value is an un-signed integer.
    UnsignedInt,
    /// The value is a signed char.
    SignedChar,
    /// The value is a un-signed char.
    UnsignedChar,
    /// The value is a float.
    Float,
    /// The value is a complex float.
    ComplexFloat,
}

/// The meaningful value range within a base type's storage.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ValueBits {
    /// The actual size of the value in bits.
    pub size: u64,
    /// The bit offset of the value from the beginning of the storage.
    pub offset: u64,
}

/// A pointer or reference type.
#[derive(Debug, Clone)]
pub struct PointerType {
    /// The type the pointer references.
    pub pointee: TypeRef,
    /// The size of a pointer.
    pub size: Size,
}

/// A type that is defined in the terms of another type.
#[derive(Debug, Clone)]
pub struct TypeDefType<'data> {
    /// The name of the type.
    pub name: Cow<'data, str>,
    /// The linked type.
    ///
    /// This resolves to [`Type::Void`] if the debug information provides no underlying type reference,
    /// for example an alias to `void` or a type declaration without a definition.
    pub ty: TypeRef,
}

/// A structure type.
#[derive(Debug, Clone)]
pub struct StructureType<'data> {
    /// The name of the structure.
    ///
    /// For anonymous structures the name may be missing.
    pub name: Option<Cow<'data, str>>,
    /// The size of the structure.
    pub size: Option<Size>,
    /// The base classes of the structure in declaration order.
    pub base_classes: Vec<BaseClass>,
    /// The data members of the structure in declaration order.
    pub members: Vec<StructureMember<'data>>,
}

/// A base class of a [structure](StructureType).
#[derive(Debug, Clone)]
pub struct BaseClass {
    /// The type of the base class.
    pub ty: TypeRef,
    /// The offset of the base class from the beginning of the derived structure, if known.
    pub offset: Option<Size>,
}

/// A member of a [structure](StructureType).
#[derive(Debug, Clone)]
pub struct StructureMember<'data> {
    /// The name of the member.
    ///
    /// The name may be missing for anonymous members.
    pub name: Option<Cow<'data, str>>,
    /// The type of the member.
    pub ty: TypeRef,
    /// The offset of this member from the beginning of the structure.
    ///
    /// `None` if the offset could not be determined.
    pub offset: Option<Size>,
    /// The size of this member's storage.
    ///
    /// If specified, this overrides the default size for the member's type.
    pub size: Option<Size>,
}

/// A size represented in bits or bytes.
#[derive(Debug, Copy, Clone)]
pub enum Size {
    /// The value is given in bytes.
    Bytes(u64),
    /// The value is given in bits.
    Bits(u64),
}

impl Default for Size {
    fn default() -> Self {
        Size::Bytes(0)
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Size::Bytes(size) => write!(f, "{size} byte{}", if size == 1 { "" } else { "s" }),
            Size::Bits(size) => write!(f, "{size} bit{}", if size == 1 { "" } else { "s" }),
        }
    }
}

/// A lexical block in one concrete function or inline instance.
///
/// The ranges already account for enclosing lexical blocks. Sharing a block
/// between its variables preserves its identity without a recursive tree.
#[derive(Debug, Clone)]
pub struct LexicalScope {
    /// Nesting within the function, starting at one for its immediate children.
    pub depth: u32,
    /// Sorted, disjoint half-open instruction ranges, relative to the image.
    pub ranges: Vec<Range<u64>>,
}

impl LexicalScope {
    /// Whether this block is active at the given instruction.
    pub fn contains(&self, address: u64) -> bool {
        let idx = self.ranges.partition_point(|r| r.end <= address);
        self.ranges.get(idx).is_some_and(|r| r.contains(&address))
    }
}

/// The static declaration shared by concrete instances of a variable.
#[derive(Debug, Clone)]
pub struct VariableDeclaration<'data> {
    /// The name of the variable.
    pub name: Cow<'data, str>,
    /// The type of the variable.
    ///
    /// May be `None` if the variable had no type information attached or it could not be parsed.
    pub ty: Option<TypeRef>,
    /// The kind of the variable.
    pub kind: VariableKind,
}

/// A concrete binding of a declaration in one function or inline instance.
#[derive(Debug, Clone)]
pub struct Variable<'data> {
    /// The source declaration, independent of the storage used by this instance.
    pub declaration: Arc<VariableDeclaration<'data>>,
    /// The enclosing block, or the entire owning function when absent.
    pub scope: Option<Arc<LexicalScope>>,
    /// Where this variable can be recovered.
    pub locations: VariableLocations,
}

/// Describes either a single expression or a PC-dependent location list.
#[derive(Debug, Clone)]
pub enum VariableLocations {
    /// The same location throughout the owning block, including disjoint ranges.
    Scope(VariableLocation),
    /// Ordered by address. Overlapping ranges can provide multiple locations at one PC.
    Ranges(Vec<VariableLocationInfo>),
}

impl Variable<'_> {
    /// Iterate concrete ranges without allocating a location list for a scope expression.
    pub fn locations(
        &self,
        function: &super::Function<'_>,
    ) -> impl Iterator<Item = VariableLocationInfo> {
        let bounds = function.address..function.end_address();
        let (whole, ranges) = match &self.locations {
            VariableLocations::Scope(location) => (Some(location), &[][..]),
            VariableLocations::Ranges(ranges) => (None, ranges.as_slice()),
        };
        let scope = self.scope.as_deref();
        let blocks = scope
            .into_iter()
            .flat_map(|s| s.ranges.iter().cloned())
            .chain(scope.is_none().then_some(bounds.clone()));
        whole
            .into_iter()
            .flat_map(move |location| {
                let bounds = bounds.clone();
                blocks.clone().filter_map(move |r| {
                    let start = r.start.max(bounds.start);
                    let end = r.end.min(bounds.end);
                    (start < end).then(|| VariableLocationInfo {
                        address: start,
                        size: end - start,
                        location: location.clone(),
                    })
                })
            })
            .chain(ranges.iter().cloned())
    }
}

#[cfg(any(feature = "dwarf", feature = "breakpad", feature = "ms"))]
impl super::Function<'_> {
    /// Restrict bindings once the concrete frame has its final extent. Inline
    /// splitting can change both ends after the debug records have been read.
    pub(crate) fn normalize_variables(&mut self) {
        let frame = self.address..self.end_address();
        let mut clipped = std::collections::HashMap::new();
        self.variables.retain_mut(|var| {
            let bounds = if let Some(block) = &mut var.scope {
                if block.ranges.first().is_some_and(|r| r.start < frame.start)
                    || block.ranges.last().is_some_and(|r| r.end > frame.end)
                {
                    // All bindings of the same block should still share its ranges.
                    *block = clipped
                        .entry(Arc::as_ptr(block))
                        .or_insert_with(|| {
                            let ranges = block
                                .ranges
                                .iter()
                                .filter_map(|r| {
                                    let range = r.start.max(frame.start)..r.end.min(frame.end);
                                    (!range.is_empty()).then_some(range)
                                })
                                .collect();
                            Arc::new(LexicalScope {
                                depth: block.depth,
                                ranges,
                            })
                        })
                        .clone();
                }
                block.ranges.as_slice()
            } else {
                std::slice::from_ref(&frame)
            };
            if bounds.is_empty() || frame.is_empty() {
                return false;
            }
            let VariableLocations::Ranges(locations) = &mut var.locations else {
                return true;
            };
            // Preserve declarations emitted without a location by the PDB parser.
            if locations.is_empty() {
                return true;
            }
            if let [range] = bounds {
                locations.retain_mut(|loc| loc.clip(range));
            } else {
                // A location may span multiple disjoint parts of a block. Keep
                // overlapping copies of the value and never bridge a gap.
                let mut parts = Vec::new();
                for loc in locations.iter() {
                    let end = loc.address.saturating_add(loc.size);
                    let first = bounds.partition_point(|r| r.end <= loc.address);
                    for range in bounds[first..].iter().take_while(|r| r.start < end) {
                        let mut part = loc.clone();
                        if part.clip(range) {
                            parts.push(part);
                        }
                    }
                }
                *locations = parts;
            }
            locations.sort_by_key(|loc| loc.address);
            if let ([range], [loc]) = (bounds, locations.as_slice())
                && loc.address == range.start
                && loc.size == range.end - range.start
            {
                var.locations = VariableLocations::Scope(loc.location.clone());
                return true;
            }
            !locations.is_empty()
        });
    }
}

/// The variable kind.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum VariableKind {
    /// The variable is a function parameter.
    Parameter,
    /// The variable is a local.
    Local,
}

impl fmt::Display for VariableKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parameter => f.write_str("parameter"),
            Self::Local => f.write_str("local"),
        }
    }
}

/// Contains metadata describing the location of a variable at runtime.
#[derive(Clone)]
pub struct VariableLocationInfo {
    /// Start of the address range of this location's validity.
    pub address: u64,
    /// Size of the range marking the end of the location's validity.
    pub size: u64,
    /// The location of the variable at runtime.
    pub location: VariableLocation,
}

#[cfg(any(feature = "dwarf", feature = "breakpad", feature = "ms"))]
impl VariableLocationInfo {
    fn clip(&mut self, range: &Range<u64>) -> bool {
        let end = self.address.saturating_add(self.size).min(range.end);
        self.address = self.address.max(range.start);
        self.size = end.saturating_sub(self.address);
        self.size != 0
    }
}

impl fmt::Debug for VariableLocationInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VariableLocationInfo")
            .field("address", &format_args!("{:#x}", self.address))
            .field("size", &format_args!("{:#x}", self.size))
            .field("location", &self.location)
            .finish()
    }
}

/// Describes the location of a variable at runtime.
#[derive(Debug, Clone)]
pub enum VariableLocation {
    /// The variable can be found in a register.
    Register {
        /// The register.
        register: Register,
    },
    /// The variable can be found in memory at an offset relative to the Canonical Frame Address
    /// (CFA).
    CfaOffset {
        /// The signed offset from the CFA.
        offset: i64,
    },
    /// The variable can be found in memory at an offset relative to the contents of a register.
    RegisterOffset {
        /// The register holding the base address.
        register: Register,
        /// The signed offset from the register's contents.
        offset: i64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_size_display() {
        assert_eq!(Size::Bytes(0).to_string(), "0 bytes");
        assert_eq!(Size::Bytes(1).to_string(), "1 byte");
        assert_eq!(Size::Bytes(2).to_string(), "2 bytes");
        assert_eq!(Size::Bits(0).to_string(), "0 bits");
        assert_eq!(Size::Bits(1).to_string(), "1 bit");
        assert_eq!(Size::Bits(2).to_string(), "2 bits");
    }
}
