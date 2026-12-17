//! Collect and serialize the optional flat variable tables.

use std::io::{self, Write};
use std::sync::Arc;

use indexmap::IndexSet;
use symbolic_debuginfo as di;
use watto::{Pod, StringTable, Writer};

use super::types::{TypeSerializer, TypeWriter, Types};
use crate::v9::raw;

#[derive(Debug, Default)]
pub(super) struct Bindings {
    frames: Vec<raw::Frame>,
    blocks: Vec<raw::Block>,
    block_ranges: Vec<raw::BlockRange>,
    variables: Vec<raw::Variable>,
    declarations: IndexSet<raw::Declaration>,
    locations: IndexSet<raw::Location>,
    list_ends: Vec<u32>,
    ranges: Vec<raw::LocationRange>,
}

impl Bindings {
    pub(super) fn add_frame(
        &mut self,
        function: &di::Function<'_>,
        function_idx: u32,
        callers: &[u32],
        ts: &mut dyn TypeSerializer,
        types: &mut TypeWriter,
        strings: &mut StringTable,
    ) {
        if callers.is_empty() {
            return;
        }
        let start = function.address as u32;
        let end = function.end_address().min(u32::MAX.into()) as u32;
        let first_variable = self.variables.len();
        // Keep declaration order. An intervening nested block may split a
        // block into multiple runs, but never duplicates a binding.
        for group in function
            .variables
            .chunk_by(|a, b| match (&a.scope, &b.scope) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            })
        {
            let block = group[0].scope.as_deref();
            if let Some(scope) = block
                && !scope
                    .ranges
                    .iter()
                    .any(|r| r.start.max(start.into()) < r.end.min(end.into()))
            {
                continue;
            }
            let first = self.variables.len();
            for var in group {
                let Some(location) = self.location(&var.locations) else {
                    continue;
                };
                let decl = &var.declaration;
                let type_idx = decl
                    .ty
                    .as_ref()
                    .and_then(|ty| ts.serialize_type(ty, types, strings))
                    .unwrap_or(raw::Type::UNKNOWN);
                let name_offset = strings.insert(&decl.name) as u32;
                let (idx, _) = self.declarations.insert_full(raw::Declaration {
                    name_offset,
                    type_idx,
                });
                let kind = match decl.kind {
                    di::VariableKind::Local => raw::Variable::LOCAL,
                    di::VariableKind::Parameter => 0,
                };
                self.variables.push(raw::Variable {
                    declaration: idx as u32 | kind,
                    location,
                });
            }
            if first == self.variables.len() {
                continue;
            }
            if let Some(scope) = block {
                self.block_ranges
                    .extend(scope.ranges.iter().filter_map(|range| {
                        let lo = range.start.max(start.into());
                        let hi = range.end.min(end.into());
                        (lo < hi).then_some(raw::BlockRange {
                            start: lo as u32,
                            end: hi as u32,
                        })
                    }));
                self.blocks.push(raw::Block {
                    first_variable: first as u32,
                    end_variable: self.variables.len() as u32,
                    end_range: self.block_ranges.len() as u32,
                });
            }
        }

        // A single inlinee can straddle more than one caller line. Index each
        // caller, sharing the same underlying bindings and location lists.
        if first_variable < self.variables.len() {
            self.frames
                .extend(callers.iter().map(|&inlined_into_idx| raw::Frame {
                    function_idx,
                    inlined_into_idx,
                    start,
                    end,
                    first_variable: first_variable as u32,
                    end_variable: self.variables.len() as u32,
                }));
        }
    }

    fn location(&mut self, locations: &di::VariableLocations) -> Option<u32> {
        match locations {
            di::VariableLocations::Scope(location) => {
                let location = raw::Location::from_di(location)?;
                Some(self.locations.insert_full(location).0 as u32)
            }
            di::VariableLocations::Ranges(ranges) => {
                let first = self.ranges.len();
                for range in ranges {
                    let Some(location) = raw::Location::from_di(&range.location) else {
                        continue;
                    };
                    let Some(end) = range
                        .address
                        .checked_add(range.size)
                        .and_then(|end| u32::try_from(end).ok())
                    else {
                        continue;
                    };
                    if range.size == 0 {
                        continue;
                    }
                    self.ranges.push(raw::LocationRange {
                        start: range.address as u32,
                        end,
                        location_idx: self.locations.insert_full(location).0 as u32,
                    });
                }
                if first == self.ranges.len() {
                    return None;
                }
                let idx = self.list_ends.len() as u32;
                self.list_ends.push(self.ranges.len() as u32);
                Some(idx | raw::Variable::LIST)
            }
        }
    }

    pub(super) fn write<W: Write>(
        mut self,
        writer: &mut Writer<W>,
        types: Types,
    ) -> io::Result<()> {
        // The tables only grow. Validate their final lengths, including the
        // bits used as tags, before emitting any of the narrowed indices.
        let too_large = || io::Error::new(io::ErrorKind::InvalidData, "variable table too large");
        let count = |n: usize| u32::try_from(n).map_err(|_| too_large());
        let header = raw::VariableHeader {
            num_frames: count(self.frames.len())?,
            num_blocks: count(self.blocks.len())?,
            num_block_ranges: count(self.block_ranges.len())?,
            num_variables: count(self.variables.len())?,
            num_declarations: count(self.declarations.len())?,
            num_locations: count(self.locations.len())?,
            num_location_lists: count(self.list_ends.len())?,
            num_location_ranges: count(self.ranges.len())?,
            num_types: count(types.types.len())?,
            num_structure_members: count(types.members.len())?,
        };
        if header.num_declarations > raw::Variable::LOCAL
            || header.num_locations > raw::Variable::LIST
            || header.num_location_lists > raw::Variable::LIST
        {
            return Err(too_large());
        }

        self.frames
            .sort_unstable_by_key(|f| (f.function_idx, f.inlined_into_idx, f.start));
        writer.align_to(8)?;
        writer.write_all(header.as_bytes())?;
        fn section<W: Write, T: Pod>(
            writer: &mut Writer<W>,
            items: impl IntoIterator<Item = T>,
        ) -> io::Result<()> {
            writer.align_to(8)?;
            for item in items {
                writer.write_all(item.as_bytes())?;
            }
            Ok(())
        }
        section(writer, self.frames)?;
        section(writer, self.blocks)?;
        section(writer, self.block_ranges)?;
        section(writer, self.variables)?;
        section(writer, self.declarations)?;
        section(writer, self.locations)?;
        section(writer, self.list_ends)?;
        section(writer, self.ranges)?;
        section(writer, types.types)?;
        section(writer, types.members)
    }
}
