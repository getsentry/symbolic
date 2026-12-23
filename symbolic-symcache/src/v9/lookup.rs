use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashSet;

use symbolic_common::{Arch, CpuFamily, Language};
use symbolic_debuginfo::Qualifiers;
use watto::StringTable;

use crate::v9::{SymCache, convert, raw};
use crate::{
    BaseClass, File, Function, PointerType, PrimitiveType, QualifiedType, StructureMember,
    StructureType, Type, TypeDefType, TypeId, VariableKind, VariableLocation, VariableLocationInfo,
};

impl<'data> SymCache<'data> {
    /// Looks up an instruction address in the v9 `SymCache`, yielding an iterator of [`SourceLocation`]s
    /// representing a hierarchy of inlined function calls.
    pub fn lookup(&self, addr: u64) -> SourceLocations<'data, '_> {
        let addr = match u32::try_from(addr) {
            Ok(addr) => addr,
            Err(_) => {
                return SourceLocations {
                    cache: self,
                    source_location_idx: u32::MAX,
                    addr: u32::MAX,
                    visited: HashSet::new(),
                };
            }
        };

        // The ranges section indexes into the tail of the source locations
        // section; `SymCache::parse` rejects caches violating that relationship.
        let source_location_start = (self.source_locations.len() - self.ranges.keys().len()) as u32;
        let mut source_location_idx = self
            .ranges
            .lookup(&raw::Range(addr))
            .map_or(u32::MAX, |idx| source_location_start + idx as u32);

        if let Some(source_location) = self.source_locations.get(source_location_idx as usize)
            && *source_location == raw::NO_SOURCE_LOCATION
        {
            source_location_idx = u32::MAX;
        }

        SourceLocations {
            cache: self,
            source_location_idx,
            addr,
            visited: HashSet::new(),
        }
    }

    pub fn get_file(&self, file_idx: u32) -> Option<File<'data>> {
        let raw_file = self.files.get(file_idx as usize)?;
        Some(File {
            comp_dir: self.get_string(raw_file.comp_dir_offset),
            directory: self.get_string(raw_file.directory_offset),
            name: self.get_string(raw_file.name_offset).unwrap_or_default(),
            srcsrv_name: self.get_string(raw_file.srcsrv_name_offset),
            srcsrv_dir: self.get_string(raw_file.srcsrv_dir_offset),
            srcsrv_revision: self.get_string(raw_file.srcsrv_revision_offset),
        })
    }

    pub fn get_function(&self, function_idx: u32) -> Option<Function<'data>> {
        let raw_function = self.functions.get(function_idx as usize)?;
        Some(Function {
            name: self.get_string(raw_function.name_offset).unwrap_or("?"),
            entry_pc: raw_function.entry_pc,
            language: Language::from_u32(raw_function.lang),
        })
    }

    pub fn get_type(&self, ty_idx: u32) -> Option<Type<'data>> {
        let raw_ty = self.types.get(ty_idx as usize)?;

        Some(match raw_ty.as_enum()? {
            raw::ty::Enum::primitive(primitive) => Type::Primitive(PrimitiveType {
                name: self.get_string(primitive.name_offset),
                size: primitive.size.into_di().unwrap_or_default(),
                value_bits: primitive.value_bits.into_di(),
                encoding: convert::u8_to_primitive_type_encoding(primitive.encoding),
            }),
            raw::ty::Enum::pointer(pointer) => Type::Pointer(PointerType {
                size: pointer.size.into_di().unwrap_or_default(),
                pointee: TypeId(pointer.pointee_idx),
            }),
            raw::ty::Enum::typedef(td) => Type::TypeDef(TypeDefType {
                name: self.get_string(td.name_offset).unwrap_or("?"),
                ty: TypeId(td.ty_idx),
            }),
            raw::ty::Enum::structure(structure) => {
                let start = structure.member_idx as usize;
                let num_base_classes = usize::from(structure.num_base_classes);
                let num_entries = num_base_classes + usize::from(structure.num_members);
                let end = start.checked_add(num_entries)?;
                let entries = self.structure_members.get(start..end)?;
                let (base_classes, members) = entries.split_at(num_base_classes);

                Type::StructureType(StructureType {
                    name: self.get_string(structure.name_offset),
                    size: structure.size.into_di(),
                    base_classes: BaseClasses(base_classes.iter()).into(),
                    members: StructureMembers {
                        string_bytes: self.string_bytes,
                        members: members.iter(),
                    }
                    .into(),
                })
            }
            raw::ty::Enum::void(_) => Type::Void,
            raw::ty::Enum::qualified(qualified) => Type::Qualified(QualifiedType {
                qualifiers: Qualifiers::from_bits_truncate(qualified.qualifiers),
                ty: TypeId(qualified.ty_idx),
            }),
        })
    }

    /// An iterator over the functions in this SymCache.
    ///
    /// Only functions with a valid entry pc, i.e., one not equal to `u32::MAX`,
    /// will be returned.
    /// Note that functions are *not* returned ordered by name or entry pc,
    /// but in insertion order, which is essentially random.
    pub fn functions(&self) -> Functions<'data> {
        Functions {
            cache: self.clone(),
            function_idx: 0,
        }
    }

    /// An iterator over the files in this SymCache.
    ///
    /// Note that files are *not* returned ordered by name or full path,
    /// but in insertion order, which is essentially random.
    pub fn files(&self) -> Files<'data> {
        Files {
            cache: self.clone(),
            file_idx: 0,
        }
    }
}

/// Iterator over the base classes of a structure.
#[derive(Clone, Debug)]
pub struct BaseClasses<'data>(std::slice::Iter<'data, raw::StructureMember>);

impl Iterator for BaseClasses<'_> {
    type Item = BaseClass;

    fn next(&mut self) -> Option<Self::Item> {
        let base = self.0.next()?;
        Some(BaseClass {
            ty: TypeId(base.type_idx),
            offset: base.offset.into_di(),
        })
    }
}

/// Iterator over the data members of a structure.
#[derive(Clone, Debug)]
pub struct StructureMembers<'data> {
    string_bytes: &'data [u8],
    members: std::slice::Iter<'data, raw::StructureMember>,
}

impl<'data> Iterator for StructureMembers<'data> {
    type Item = StructureMember<'data>;

    fn next(&mut self) -> Option<Self::Item> {
        let member = self.members.next()?;
        Some(StructureMember {
            name: StringTable::read(self.string_bytes, member.name_offset as usize).ok(),
            ty: TypeId(member.type_idx),
            offset: member.offset.into_di(),
            size: member.size.into_di(),
        })
    }
}

/// A source location as included in the SymCache.
///
/// A `SourceLocation` represents source information about a particular instruction.
/// It always has a `[Function]` associated with it and may also have a `[File]` and a line number.
#[derive(Debug, Clone)]
pub struct SourceLocation<'data, 'cache> {
    cache: &'cache SymCache<'data>,
    source_location: &'data raw::SourceLocation,
    addr: u32,
    base_fn: Cell<Option<(u32, u8)>>,
}

impl<'data, 'cache> SourceLocation<'data, 'cache> {
    /// The source line corresponding to the instruction.
    ///
    /// 0 denotes an unknown line number.
    pub fn line(&self) -> u32 {
        self.source_location.line
    }

    /// The source file corresponding to the instruction.
    pub fn file(&self) -> Option<File<'data>> {
        self.cache.get_file(self.source_location.file_idx)
    }

    /// The function corresponding to the instruction.
    pub fn function(&self) -> Function<'data> {
        self.cache
            .get_function(self.source_location.function_idx)
            .unwrap_or_default()
    }

    /// The variables available at this instruction.
    pub fn variables(&self) -> Variables<'data, 'cache> {
        let (base_fn_idx, depth) = self.resolve_base();

        let (current, remaining) = self
            .cache
            .function_variables
            .get(base_fn_idx as usize)
            // We can potentially optimize here and use a binary search as variables are
            // sorted by their depth. This likely requires some minimum `num_variables` breakpoint
            // to beat the linear search though.
            .map(|fv| (fv.variable_idx, fv.num_variables))
            .unwrap_or((u32::MAX, 0));

        Variables {
            cache: self.cache,
            current,
            remaining,
            addr: self.addr,
            depth,
        }
    }

    /// Calculates the inline depth of this source location.
    ///
    /// A location which is part of a non-inlined 'outermost' function is at depth 0,
    /// if the location was inlined into an outermost function it is at depth 1.
    ///
    /// Returns `u8::MAX` if the depth cannot be resolved, because the inlinee chain is too deep.
    fn resolve_base(&self) -> (u32, u8) {
        if let Some(cached) = self.base_fn.get() {
            return cached;
        }

        let mut current = self.source_location;
        let mut depth = 0;
        while current.inlined_into_idx != u32::MAX && depth < u8::MAX {
            match self
                .cache
                .source_locations
                .get(current.inlined_into_idx as usize)
            {
                Some(parent) => {
                    current = parent;
                    depth += 1;
                }
                None => break,
            }
        }

        self.base_fn.set(Some((current.function_idx, depth)));
        (current.function_idx, depth)
    }
}

/// An Iterator that yields [`SourceLocation`]s, representing an inlining hierarchy.
#[derive(Debug, Clone)]
pub struct SourceLocations<'data, 'cache> {
    cache: &'cache SymCache<'data>,
    source_location_idx: u32,
    addr: u32,
    visited: HashSet<u32>,
}

impl<'data, 'cache> Iterator for SourceLocations<'data, 'cache> {
    type Item = SourceLocation<'data, 'cache>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.source_location_idx == u32::MAX {
            return None;
        }
        self.cache
            .source_locations
            .get(self.source_location_idx as usize)
            .and_then(|source_location| {
                if !self.visited.insert(self.source_location_idx) {
                    return None;
                }

                self.source_location_idx = source_location.inlined_into_idx;

                Some(SourceLocation {
                    cache: self.cache,
                    source_location,
                    addr: self.addr,
                    base_fn: None.into(),
                })
            })
    }
}

/// Iterator returned by [`SymCache::functions`]; see documentation there.
#[derive(Debug, Clone)]
pub struct Functions<'data> {
    cache: SymCache<'data>,
    function_idx: u32,
}

impl<'data> Iterator for Functions<'data> {
    type Item = Function<'data>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut function = self.cache.get_function(self.function_idx);

        while let Some(ref f) = function {
            if f.entry_pc == u32::MAX {
                self.function_idx += 1;
                function = self.cache.get_function(self.function_idx);
            } else {
                break;
            }
        }

        if function.is_some() {
            self.function_idx += 1;
        }

        function
    }
}

/// Iterator returned by [`SymCache::files`]; see documentation there.
#[derive(Debug, Clone)]
pub struct Files<'data> {
    cache: SymCache<'data>,
    file_idx: u32,
}

impl<'data> Iterator for Files<'data> {
    type Item = File<'data>;

    fn next(&mut self) -> Option<Self::Item> {
        let file = self.cache.get_file(self.file_idx);
        if file.is_some() {
            self.file_idx += 1;
        }
        file
    }
}

/// Iterator returned by [`SourceLocation::variables`]; see documentation there.
#[derive(Debug, Clone)]
pub struct Variables<'data, 'cache> {
    cache: &'cache SymCache<'data>,
    current: u32,
    remaining: u32,
    addr: u32,
    depth: u8,
}

impl<'data, 'cache> Iterator for Variables<'data, 'cache> {
    type Item = Variable<'data, 'cache>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.current == u32::MAX {
            return None;
        }

        while self.remaining > 0 {
            let variable = self.cache.variables.get(self.current as usize)?;
            self.remaining -= 1;
            self.current += 1;

            // Note: variables are stored ordered by their depth.
            match variable.depth.cmp(&self.depth) {
                // We need to still search for the start of the variable block matching this depth.
                Ordering::Less => continue,
                // This is a match.
                Ordering::Equal => {
                    return Some(Variable {
                        cache: self.cache,
                        variable,
                        addr: self.addr,
                    });
                }
                // All variables at that depth are exhausted.
                Ordering::Greater => return None,
            }
        }

        None
    }
}

#[derive(Debug, Clone)]
pub struct Variable<'data, 'cache> {
    cache: &'cache SymCache<'data>,
    variable: &'data raw::Variable,
    addr: u32,
}

impl<'data, 'cache> Variable<'data, 'cache> {
    /// The variable name.
    pub fn name(&self) -> Option<&'data str> {
        self.cache.get_string(self.variable.name_offset)
    }

    /// The kind of the variable.
    pub fn kind(&self) -> VariableKind {
        convert::u8_to_variable_kind(self.variable.kind)
    }

    /// The type of the variable.
    pub fn ty(&self) -> Option<Type<'data>> {
        self.cache.get_type(self.variable.type_idx)
    }

    /// All valid and active locations of this variable at the current instruction.
    pub fn locations(&self) -> VariableLocations<'data> {
        let start = self.variable.location_idx as usize;
        let end = start + self.variable.num_locations as usize;

        // Can use a binary search here similar to what we can do for variables and their depth,
        // just only for the end index.
        //
        // Locations are ordered by their start address, meaning we can pin point the first start
        // address which is past our search address (`self.addr`).
        //
        // This will likely also only pay off when there is a minimum amount of locations available,
        // otherwise the linear search will just beat it.
        let locations = self.cache.variable_locations.get(start..end).unwrap_or(&[]);

        VariableLocations {
            locations: locations.iter(),
            cpu_family: Arch::from_u32(self.cache.header.arch).cpu_family(),
            addr: self.addr,
        }
    }
}

#[derive(Debug, Clone)]
pub struct VariableLocations<'data> {
    locations: std::slice::Iter<'data, raw::VariableLocationInfo>,
    cpu_family: CpuFamily,
    addr: u32,
}

impl<'data> Iterator for VariableLocations<'data> {
    type Item = VariableLocationInfo;

    fn next(&mut self) -> Option<Self::Item> {
        for location in self.locations.by_ref() {
            // Start is past the search address, it cannot match
            if location.start > self.addr {
                return None;
            }

            if self.addr < location.start + location.size {
                let vl = match location.location() {
                    Some(raw::location::Enum::register(reg)) => {
                        let Some(register) = convert::u16_to_register(self.cpu_family, reg.id)
                        else {
                            continue;
                        };
                        VariableLocation::Register { register }
                    }
                    Some(raw::location::Enum::cfa_offset(co)) => VariableLocation::CfaOffset {
                        offset: co.offset.into(),
                    },
                    Some(raw::location::Enum::register_offset(ro)) => {
                        let Some(register) = convert::u16_to_register(self.cpu_family, ro.id)
                        else {
                            continue;
                        };
                        VariableLocation::RegisterOffset {
                            register,
                            offset: ro.offset.into(),
                        }
                    }
                    None => {
                        debug_assert!(false, "invalid variable location kind");
                        continue;
                    }
                };

                return Some(VariableLocationInfo {
                    address: location.start.into(),
                    size: location.size.into(),
                    location: vl,
                });
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use symbolic_common::DebugId;
    use watto::Pod;

    use super::*;
    use crate::utils::Reader;
    use crate::v9::sparse::Index;

    /// A symcache whose source locations are inlined into each other in a cycle.
    ///
    /// Source location `2` is the one the single range at address `0` resolves to, and the
    /// inline chain from there is `2 -> 1 -> 2 -> ...`.
    #[test]
    fn test_lookup_terminates_on_inline_cycle() {
        let header = raw::Header {
            debug_id: DebugId::default(),
            arch: 0,
            num_files: 0,
            num_functions: 1,
            num_source_locations: 3,
            num_ranges: 1,
            string_bytes: 0,
            variable_header: 0,
            range_sparse_index: 0,
            _reserved: [0; _],
        };

        let functions = [raw::Function {
            name_offset: u32::MAX,
            _comp_dir_offset: u32::MAX,
            entry_pc: 0,
            lang: 0,
        }];

        let source_location = |inlined_into_idx| raw::SourceLocation {
            file_idx: u32::MAX,
            line: 0,
            function_idx: 0,
            inlined_into_idx,
        };
        let source_locations = [
            source_location(u32::MAX),
            source_location(2),
            source_location(1),
        ];
        let ranges = [raw::Range(0)];

        let cache = SymCache {
            header: &header,
            files: &[],
            functions: &functions,
            source_locations: &source_locations,
            ranges: Index::disabled()
                .read(
                    &mut Reader::new(ranges.as_bytes()),
                    header.num_ranges as usize,
                )
                .unwrap(),
            string_bytes: &[],
            variable_header: None,
            function_variables: &[],
            variables: &[],
            variable_locations: &[],
            types: &[],
            structure_members: &[],
        };

        // Without cycle detection, this iterator would never terminate.
        assert_eq!(cache.lookup(0).count(), 2);
    }
}
