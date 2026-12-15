use gimli::{AttributeValue, DebuggingInformationEntry, Operation, UnitOffset, constants};

use crate::dwarf::{DwarfError, DwarfTypeRef, Slice, UnitRef};
use crate::{
    BaseClass, PointerType, PrimitiveType, PrimitiveTypeEncoding, Qualifiers, Size,
    StructureMember, StructureType, Type, TypeDefType, ValueBits,
};

pub fn parse_type<'d>(
    unit: UnitRef<'d, '_>,
    offset: UnitOffset,
) -> Result<Option<Type<'d>>, DwarfError> {
    let entry = unit.unit.entry(offset)?;

    Ok(match entry.tag {
        constants::DW_TAG_base_type => parse_base_type(unit, entry).map(Type::Primitive),
        constants::DW_TAG_pointer_type
        | constants::DW_TAG_reference_type
        | constants::DW_TAG_rvalue_reference_type => {
            parse_pointer_type(unit, entry).map(Type::Pointer)
        }
        constants::DW_TAG_typedef => parse_typedef(unit, entry).map(Type::TypeDef),
        constants::DW_TAG_structure_type | constants::DW_TAG_class_type => {
            parse_structure_type(unit, entry)?.map(Type::StructureType)
        }
        _ => None,
    })
}

/// Parses a type modifier entry (DWARF 5 §5.3).
///
/// A modifier entry applies a qualifier to the type that its `DW_AT_type` attribute references.
/// The supported modifiers are:
///
/// - `DW_TAG_const_type`: [`Qualifiers::CONST`]
/// - `DW_TAG_volatile_type`: [`Qualifiers::VOLATILE`]
/// - `DW_TAG_restrict_type`: [`Qualifiers::RESTRICT`]
///
/// Returns the qualifier and the reference to the modified type. The reference is `None` if the
/// entry has no `DW_AT_type`, which means it qualifies `void`. Returns `None` if the entry is not a
/// supported modifier, or if its `DW_AT_type` cannot be resolved.
pub fn parse_modifier(
    unit: UnitRef<'_, '_>,
    offset: UnitOffset,
) -> Result<Option<(Qualifiers, Option<DwarfTypeRef>)>, DwarfError> {
    let entry = unit.unit.entry(offset)?;

    let qualifiers = match entry.tag {
        constants::DW_TAG_const_type => Qualifiers::CONST,
        constants::DW_TAG_volatile_type => Qualifiers::VOLATILE,
        constants::DW_TAG_restrict_type => Qualifiers::RESTRICT,
        _ => return Ok(None),
    };

    let Some(attr) = entry
        .attrs
        .into_iter()
        .find(|attr| attr.name() == constants::DW_AT_type)
    else {
        return Ok(Some((qualifiers, None)));
    };

    Ok(unit.to_type_ref(attr).map(|ty| (qualifiers, Some(ty))))
}

fn parse_base_type<'d>(
    unit: UnitRef<'d, '_>,
    entry: DebuggingInformationEntry<Slice<'d>>,
) -> Option<PrimitiveType<'d>> {
    let mut name = None;
    let mut encoding = None;
    let mut byte_size = None;
    let mut bit_size = None;
    let mut data_bit_offset = None;

    for attr in entry.attrs {
        match attr.name() {
            constants::DW_AT_name => {
                // May also need to check `DW_AT_specification` and `DW_AT_abstract_origin` for the name.
                name = unit.string_value(attr.value());
            }
            constants::DW_AT_byte_size => byte_size = attr.udata_value(),
            constants::DW_AT_bit_size => bit_size = attr.udata_value(),
            constants::DW_AT_data_bit_offset => data_bit_offset = attr.udata_value(),
            constants::DW_AT_encoding => {
                use AttributeValue::Encoding;
                encoding = Some(match attr.value() {
                    Encoding(constants::DW_ATE_boolean) => PrimitiveTypeEncoding::Boolean,
                    Encoding(constants::DW_ATE_address) => PrimitiveTypeEncoding::Address,
                    Encoding(constants::DW_ATE_signed) => PrimitiveTypeEncoding::SignedInt,
                    Encoding(constants::DW_ATE_unsigned) => PrimitiveTypeEncoding::UnsignedInt,
                    Encoding(constants::DW_ATE_signed_char) => PrimitiveTypeEncoding::SignedChar,
                    Encoding(constants::DW_ATE_unsigned_char) => {
                        PrimitiveTypeEncoding::UnsignedChar
                    }
                    Encoding(constants::DW_ATE_float) => PrimitiveTypeEncoding::Float,
                    Encoding(constants::DW_ATE_complex_float) => {
                        PrimitiveTypeEncoding::ComplexFloat
                    }
                    _ => continue,
                });
            }
            _ => {}
        }
    }

    let (size, value_bits) = match (byte_size, bit_size) {
        (Some(byte_size), Some(bit_size)) => (
            Size::Bytes(byte_size),
            Some(ValueBits {
                size: bit_size,
                offset: data_bit_offset.unwrap_or(0),
            }),
        ),
        (Some(byte_size), None) => (Size::Bytes(byte_size), None),
        (None, Some(bit_size)) => (
            Size::Bits(bit_size),
            data_bit_offset.map(|offset| ValueBits {
                size: bit_size,
                offset,
            }),
        ),
        (None, None) => return None,
    };

    Some(PrimitiveType {
        name,
        encoding,
        size,
        value_bits,
    })
}

fn parse_pointer_type<'d>(
    unit: UnitRef<'d, '_>,
    entry: DebuggingInformationEntry<Slice<'d>>,
) -> Option<PointerType> {
    let mut pointee = None;
    let mut size = None;

    for attr in entry.attrs {
        match attr.name() {
            // Return `None` if `DW_AT_type` is present but cannot be resolved, rather than
            // treating the pointer as `void*`.
            constants::DW_AT_type => pointee = Some(unit.to_type_ref(attr)?),
            constants::DW_AT_byte_size => {
                size = attr.udata_value().map(Size::Bytes);
            }
            constants::DW_AT_bit_size => {
                size = attr.udata_value().map(Size::Bits);
            }
            _ => {}
        }
    }

    Some(PointerType {
        pointee: pointee.unwrap_or_else(DwarfTypeRef::void).into(),
        size: size.unwrap_or_else(|| Size::Bytes(unit.unit.encoding().address_size.into())),
    })
}

fn parse_typedef<'d>(
    unit: UnitRef<'d, '_>,
    entry: DebuggingInformationEntry<Slice<'d>>,
) -> Option<TypeDefType<'d>> {
    let mut name = None;
    let mut ty = None;

    for attr in entry.attrs {
        match attr.name() {
            constants::DW_AT_name => {
                name = unit.string_value(attr.value());
            }
            constants::DW_AT_type => ty = Some(unit.to_type_ref(attr)?),
            _ => {}
        }
    }

    Some(TypeDefType {
        name: name?,
        ty: ty.unwrap_or_else(DwarfTypeRef::void).into(),
    })
}

fn parse_structure_type<'d>(
    unit: UnitRef<'d, '_>,
    entry: DebuggingInformationEntry<Slice<'d>>,
) -> Result<Option<StructureType<'d>>, DwarfError> {
    let offset = entry.offset();

    let mut name = None;
    let mut size = None;
    let mut base_classes = Vec::new();
    let mut members = Vec::new();

    for attr in entry.attrs {
        match attr.name() {
            constants::DW_AT_name => {
                name = unit.string_value(attr.value());
            }
            constants::DW_AT_byte_size => {
                size = attr.udata_value().map(Size::Bytes);
            }
            constants::DW_AT_bit_size => {
                size = attr.udata_value().map(Size::Bits);
            }
            _ => {}
        }
    }

    let mut tree = unit.unit.entries_tree(Some(offset))?;
    let root = tree.root()?;
    let mut children = root.children();

    while let Some(child) = children.next()? {
        let entry = child.entry();
        match entry.tag {
            constants::DW_TAG_inheritance => base_classes.extend(parse_base_class(unit, entry)),
            constants::DW_TAG_member => members.extend(parse_member(unit, entry)),
            _ => {}
        }
    }

    Ok(Some(StructureType {
        name: name,
        size,
        base_classes,
        members,
    }))
}

fn parse_base_class<'d>(
    unit: UnitRef<'d, '_>,
    entry: &DebuggingInformationEntry<Slice<'d>>,
) -> Option<BaseClass> {
    let ty = unit.to_type_ref(*entry.attr(constants::DW_AT_type)?)?;
    let offset = entry
        .attr_value(constants::DW_AT_data_member_location)
        .and_then(|location| {
            if let Some(offset) = location.udata_value() {
                return Some(Size::Bytes(offset));
            }

            // Currently we only support a single static offset.
            //
            // This mirrors the variable location parsing, at a later stage we may support more
            // dynamic chains of operations.
            let mut operations = location.exprloc_value()?.operations(unit.unit.encoding());
            let Operation::PlusConstant { value } = operations.next().ok()?? else {
                return None;
            };
            if operations.next().ok()?.is_some() {
                return None;
            }
            Some(Size::Bytes(value))
        });

    Some(BaseClass {
        ty: ty.into(),
        offset,
    })
}

fn parse_member<'d>(
    unit: UnitRef<'d, '_>,
    entry: &DebuggingInformationEntry<Slice<'d>>,
) -> Option<StructureMember<'d>> {
    if entry.attr_value(constants::DW_AT_declaration) == Some(AttributeValue::Flag(true)) {
        return None;
    }

    let mut name = None;
    let mut ty = None;
    let mut offset = None;
    let mut size = None;

    for &attr in &entry.attrs {
        match attr.name() {
            constants::DW_AT_name => {
                name = unit.string_value(attr.value());
            }
            constants::DW_AT_type => {
                ty = unit.to_type_ref(attr).map(Into::into);
            }
            constants::DW_AT_data_member_location => {
                offset = Some(attr.udata_value().map(Size::Bytes));
            }
            constants::DW_AT_data_bit_offset => {
                offset = Some(attr.udata_value().map(Size::Bits));
            }
            constants::DW_AT_byte_size => {
                size = attr.udata_value().map(Size::Bytes);
            }
            constants::DW_AT_bit_size => {
                size = attr.udata_value().map(Size::Bits);
            }
            _ => {}
        }
    }

    let offset = match offset {
        Some(Some(offset)) => Some(offset),
        // DWARF 5 §5.7.6 - Offset zero is implied when both offset attributes are absent.
        None => Some(Size::Bytes(0)),
        // `DW_AT_data_member_location` can possibly be an expression which is currently not
        // supported, hence we do store and allow `None`. Practically in DWARF an offset is
        // always required.
        Some(None) => None,
    };

    Some(StructureMember {
        name,
        ty: ty?,
        offset,
        size,
    })
}
