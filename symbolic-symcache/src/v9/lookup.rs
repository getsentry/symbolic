use std::collections::HashSet;

use symbolic_common::{Arch, CpuFamily, Language};
use symbolic_debuginfo::Qualifiers;
use watto::StringTable;

use crate::v9::{SymCache, convert, raw};
use crate::{
    BaseClass, File, Function, PointerType, PrimitiveType, QualifiedType, StructureMember,
    StructureType, Type, TypeDefType, TypeId, VariableKind, VariableLocationInfo,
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
        let source_location_start = (self.source_locations.len() - self.ranges.len()) as u32;
        let mut source_location_idx = match self.ranges.binary_search_by_key(&addr, |r| r.0) {
            Ok(idx) => source_location_start + idx as u32,
            Err(0) => u32::MAX,
            Err(idx) => source_location_start + idx as u32 - 1,
        };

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
        let bindings = &self.cache.bindings;
        let key = (
            self.source_location.function_idx,
            self.source_location.inlined_into_idx,
        );
        let pos = bindings.frames.partition_point(|f| {
            ((f.function_idx, f.inlined_into_idx), f.start) <= (key, self.addr)
        });
        let frame = bindings.frames[..pos]
            .last()
            .filter(|f| (f.function_idx, f.inlined_into_idx) == key && self.addr < f.end);
        let current = frame.map_or(0, |f| f.first_variable);
        Variables {
            cache: self.cache,
            current,
            frame,
            block: bindings
                .blocks
                .partition_point(|b| b.end_variable <= current),
            addr: self.addr,
        }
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
    frame: Option<&'data raw::Frame>,
    block: usize,
    addr: u32,
}

/// Return a slice indexed by cumulative exclusive ends, including the first
/// list whose implicit lower bound is zero. All offsets are untrusted.
fn list<T>(items: &[T], previous: Option<u32>, end: u32) -> Option<&[T]> {
    items.get(previous.unwrap_or(0) as usize..end as usize)
}

impl<'data, 'cache> Iterator for Variables<'data, 'cache> {
    type Item = Variable<'data, 'cache>;

    fn next(&mut self) -> Option<Self::Item> {
        let frame = self.frame?;
        let tables = &self.cache.bindings;
        while self.current < frame.end_variable {
            let mut bounds = frame.start..frame.end;
            if let Some(block) = tables.blocks.get(self.block)
                && block.first_variable <= self.current
            {
                if block.end_variable <= self.current {
                    return None;
                }
                let previous = self
                    .block
                    .checked_sub(1)
                    .map(|i| tables.blocks[i].end_range);
                let parts = list(tables.block_ranges, previous, block.end_range)?;
                let pos = parts.partition_point(|r| r.end <= self.addr);
                let Some(part) = parts.get(pos).filter(|r| r.start <= self.addr) else {
                    self.current = block.end_variable;
                    self.block += 1;
                    continue;
                };
                bounds = part.start..part.end;
                if self.current + 1 == block.end_variable {
                    self.block += 1;
                }
            }
            let variable = tables.variables.get(self.current as usize)?;
            self.current += 1;
            let idx = variable.declaration & !raw::Variable::LOCAL;
            let declaration = tables.declarations.get(idx as usize)?;
            return Some(Variable {
                cache: self.cache,
                variable,
                declaration,
                addr: self.addr,
                bounds,
            });
        }
        None
    }
}

#[derive(Debug, Clone)]
pub struct Variable<'data, 'cache> {
    cache: &'cache SymCache<'data>,
    variable: &'data raw::Variable,
    declaration: &'data raw::Declaration,
    addr: u32,
    bounds: std::ops::Range<u32>,
}

impl<'data> Variable<'data, '_> {
    pub fn name(&self) -> Option<&'data str> {
        self.cache.get_string(self.declaration.name_offset)
    }

    pub fn kind(&self) -> VariableKind {
        if self.variable.declaration & raw::Variable::LOCAL == 0 {
            VariableKind::Parameter
        } else {
            VariableKind::Local
        }
    }

    pub fn ty(&self) -> Option<Type<'data>> {
        self.cache.get_type(self.declaration.type_idx)
    }

    pub fn locations(&self) -> VariableLocations<'data> {
        let tables = &self.cache.bindings;
        let id = self.variable.location;
        let mut result = VariableLocations {
            locations: tables.locations,
            ranges: [].iter(),
            whole: None,
            cpu_family: Arch::from_u32(self.cache.header.arch).cpu_family(),
            addr: self.addr,
        };
        if id & raw::Variable::LIST == 0 {
            result.whole = Some(raw::LocationRange {
                start: self.bounds.start,
                end: self.bounds.end,
                location_idx: id,
            });
        } else {
            let idx = (id & !raw::Variable::LIST) as usize;
            if let Some(&end) = tables.list_ends.get(idx) {
                let previous = idx.checked_sub(1).map(|i| tables.list_ends[i]);
                result.ranges = list(tables.ranges, previous, end)
                    .unwrap_or_default()
                    .iter();
            }
        }
        result
    }
}

/// All active copies of a value, including overlapping explicit ranges.
#[derive(Debug, Clone)]
pub struct VariableLocations<'data> {
    locations: &'data [raw::Location],
    ranges: std::slice::Iter<'data, raw::LocationRange>,
    whole: Option<raw::LocationRange>,
    cpu_family: CpuFamily,
    addr: u32,
}

impl Iterator for VariableLocations<'_> {
    type Item = VariableLocationInfo;

    fn next(&mut self) -> Option<Self::Item> {
        for range in self
            .whole
            .take()
            .into_iter()
            .chain(self.ranges.by_ref().copied())
        {
            if range.start > self.addr {
                return None;
            }
            if self.addr < range.end
                && let Some(location) = self
                    .locations
                    .get(range.location_idx as usize)
                    .and_then(|loc| loc.into_di(self.cpu_family))
            {
                return Some(VariableLocationInfo {
                    address: range.start.into(),
                    size: (range.end - range.start).into(),
                    location,
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use symbolic_common::DebugId;

    use super::*;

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
            _reserved: [0; 14],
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
            ranges: &ranges,
            string_bytes: &[],
            variable_header: None,
            bindings: Default::default(),
            types: &[],
            structure_members: &[],
        };

        // Without cycle detection, this iterator would never terminate.
        assert_eq!(cache.lookup(0).count(), 2);
    }
}
