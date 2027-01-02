//! Contains utilities for parsing a WASM module to retrieve the information needed by [`super::WasmObject`]

use std::sync::Arc;

use super::WasmError;
use crate::{
    Parse, ParseObjectOptions,
    base::{ObjectKind, Symbol},
    wasm::WasmObject,
};
use wasmparser::{
    BinaryReader, CompositeInnerType, FuncValidatorAllocations, NameSectionReader, Payload,
    TypeRef, Validator, WasmFeatures,
};

#[derive(Default)]
struct BitVec {
    data: Vec<u64>,
    len: usize,
}

impl BitVec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn resize(&mut self, count: usize, value: bool) {
        self.data.resize(
            count.div_ceil(u64::BITS as usize),
            if value { u64::MAX } else { u64::MIN },
        );
        self.len = count;
    }

    pub fn set(&mut self, index: usize, value: bool) {
        assert!(index < self.len);
        let vec_index = index / u64::BITS as usize;
        let item_bit = index % u64::BITS as usize;
        if value {
            self.data[vec_index] |= 1 << item_bit;
        } else {
            self.data[vec_index] &= !(1 << item_bit);
        }
    }

    pub fn get(&self, index: usize) -> Option<bool> {
        if index >= self.len {
            None
        } else {
            let vec_index = index / u64::BITS as usize;
            let item_bit = index % u64::BITS as usize;
            Some(self.data[vec_index] & (1 << item_bit) != 0)
        }
    }
}

impl<'data> super::WasmObject<'data> {
    /// Tries to parse a WASM from the given slice.
    pub fn parse(data: &'data [u8]) -> Result<Self, WasmError> {
        WasmObject::parse_with_opts(data, ParseObjectOptions::default())
    }
}

impl<'d> Parse<'d> for WasmObject<'d> {
    type Error = WasmError;

    fn test(data: &[u8]) -> bool {
        Self::test(data)
    }

    fn parse_with_opts(data: &'d [u8], _opts: ParseObjectOptions) -> Result<Self, Self::Error> {
        let mut code_offset = 0;
        let mut build_id = None;
        let mut dwarf_sections = Vec::new();
        let mut kind = ObjectKind::Debug;

        // In "normal" wasm modules the only types will be function signatures, but in the future it
        // could contain types used for module linking, but we don't actually care about the types,
        // just that the function references a valid signature, so we just keep a bitset of the function
        // signatures to verify that
        let mut func_sigs = BitVec::new();
        let features = WasmFeatures::all();
        let mut validator = Validator::new_with_features(features);
        let mut funcs = Vec::new();
        let mut num_imported_funcs = 0u32;
        let mut func_allocs = FuncValidatorAllocations::default();

        // Parse the wasm file to pull out the function and their starting address, size, and name
        // Note that the order of the payloads here are the order that they will appear in (valid)
        // wasm binaries, other than the sections that we need to parse to validate the module, which
        // are at the end
        for payload in wasmparser::Parser::new(0).parse_all(data) {
            let payload = payload?;
            match payload {
                // The type section contains, well, types, specifically, function signatures that are
                // later referenced by the function section.
                Payload::TypeSection(tsr) => {
                    validator.type_section(&tsr)?;

                    let mut type_index = 0;
                    for group in tsr {
                        for ty in group?.into_types() {
                            func_sigs.resize(type_index + 1, false);
                            let ty_is_func =
                                matches!(ty.composite_type.inner, CompositeInnerType::Func(_));
                            func_sigs.set(type_index, ty_is_func);
                            type_index += 1;
                        }
                    }
                }
                // Imported functions and local functions both use the same ID space, but imported
                // functions are never exposed, so we just need to account for the id offset later
                // when parsing the local functions
                Payload::ImportSection(isr) => {
                    validator.import_section(&isr)?;

                    for imports in isr {
                        let imports = imports?;
                        for import in imports {
                            let (_start, import) = import?;
                            if let TypeRef::Func(id) | TypeRef::FuncExact(id) = import.ty {
                                if !func_sigs.get(id as usize).unwrap_or(false) {
                                    return Err(WasmError::UnknownFunctionType);
                                }

                                num_imported_funcs += 1;
                            }
                        }
                    }
                }
                // The function section declares all of the local functions present in the module
                Payload::FunctionSection(fsr) => {
                    validator.function_section(&fsr)?;

                    if fsr.count() > 0 {
                        kind = ObjectKind::Library;
                    }

                    funcs.reserve(fsr.count() as usize);

                    // We actually don't care about the type signature of the function, other than that
                    // they exist
                    for id in fsr {
                        if !func_sigs.get(id? as usize).unwrap_or(false) {
                            return Err(WasmError::UnknownFunctionType);
                        }
                    }
                }

                // The code section contains the actual function bodies, this payload is emitted at
                // the beginning of the section. This one is important as the code section offset is
                // used to calculate relative addresses in a `DwarfDebugSession`
                Payload::CodeSectionStart {
                    unchecked_range, ..
                } => {
                    validator.code_section_start(&unchecked_range)?;
                    code_offset = unchecked_range.start;
                }
                // We get one of these for each local function body
                Payload::CodeSectionEntry(body) => {
                    let mut validator = validator
                        .code_section_entry(&body)?
                        .into_validator(func_allocs);

                    let (address, size) = get_function_info(body, &mut validator)?;

                    func_allocs = validator.into_allocations();

                    funcs.push(Symbol {
                        name: None,
                        address,
                        size,
                    });
                }

                Payload::ModuleSection {
                    unchecked_range, ..
                } => {
                    validator.module_section(&unchecked_range)?;
                }
                // There are several custom sections that we need
                Payload::CustomSection(reader) => {
                    match reader.name() {
                        // https://github.com/WebAssembly/tool-conventions/blob/main/BuildId.md defines
                        // the build iD section to contain a varuint32 length followed by the actual ID.
                        "build_id" => {
                            let mut reader = reader.data_reader();
                            if reader.bytes_remaining() == 16 {
                                // If the section contains exactly 16 bytes, we assume that the contents
                                // are a UUID written before the length + payload format was standardized.
                                build_id = Some(reader.read_bytes(16)?);
                            } else {
                                let len = reader.read_var_u32()?;
                                build_id = Some(reader.read_bytes(len as usize)?);
                            }
                        }
                        // All of the dwarf debug sections (.debug_frame, .debug_info etc) start with a `.`, and
                        // are the only ones we need for walking the debug info
                        debug if debug.starts_with('.') => {
                            dwarf_sections.push((debug, reader.data()));
                        }
                        // The name section contains the symbol names for items, notably functions
                        "name" => {
                            let reader = BinaryReader::new_features(
                                reader.data(),
                                reader.data_offset(),
                                features,
                            );
                            let nsr = NameSectionReader::new(reader);

                            for name in nsr {
                                if let wasmparser::Name::Function(fnames) = name? {
                                    for fname in fnames {
                                        let fname = fname?;

                                        // The names for imported functions are also in this table, but
                                        // we don't care about them
                                        if fname.index >= num_imported_funcs
                                            && let Some(func) = funcs.get_mut(
                                                (fname.index - num_imported_funcs) as usize,
                                            )
                                        {
                                            func.name =
                                                Some(std::borrow::Cow::Borrowed(fname.name));
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }

                // All other sections are not used by this crate, but some (eg table/memory/global)
                // are needed to validate the sections that we do care about, so we just validate all
                // of the payloads we don't use to be sure
                payload => {
                    validator.payload(&payload)?;
                }
            }
        }

        Ok(Self {
            dwarf_sections: Arc::from(dwarf_sections),
            funcs: Arc::from(funcs),
            build_id,
            data,
            code_offset,
            kind,
        })
    }
}

fn get_function_info(
    body: wasmparser::FunctionBody,
    validator: &mut wasmparser::FuncValidator<wasmparser::ValidatorResources>,
) -> Result<(u64, u64), WasmError> {
    let mut locals_reader = body.get_binary_reader();
    let function_address = locals_reader.original_position();

    // locals, we _can_ just skip this, but might as well validate while we're here
    {
        for _ in 0..locals_reader.read_var_u32()? {
            let pos = locals_reader.original_position();
            let count = locals_reader.read()?;
            let ty = locals_reader.read()?;
            validator.define_locals(pos, count, ty)?;
        }
    }

    let mut operators_reader = body.get_operators_reader()?;
    while !operators_reader.eof() {
        let pos = operators_reader.original_position();
        let inst = operators_reader.read()?;
        validator.op(pos, &inst)?;
    }

    operators_reader.finish()?;

    Ok((
        function_address,
        operators_reader.original_position() - function_address,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module whose type section holds a single recursion group of two types (a struct and a
    /// function), with one function using the function type. Function types are referenced by
    /// type index, which counts every type of every group.
    #[test]
    fn parse_module_with_multi_type_rec_group() {
        #[rustfmt::skip]
        let data: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic + version
            // type section: one rec group { struct (field i32), func (i32) -> i32 }
            0x01, 0x0c, 0x01, 0x4e, 0x02, 0x5f, 0x01, 0x7f, 0x00, 0x60, 0x01, 0x7f, 0x01, 0x7f,
            // function section: one function of type index 1
            0x03, 0x02, 0x01, 0x01,
            // code section: `local.get 0`
            0x0a, 0x06, 0x01, 0x04, 0x00, 0x20, 0x00, 0x0b,
        ];

        let object = WasmObject::parse(data).expect("module with a rec group should parse");
        assert_eq!(object.kind(), ObjectKind::Library);
    }

    /// Prefix of the Kotlin/Wasm module attached to issue #1090. The type section is the
    /// compiler's own bytes: four recursion groups, 17 types, and a function of type index 4.
    #[test]
    fn parse_kotlin_wasm_rec_group_fixture() {
        let data = std::fs::read(symbolic_testutils::fixture(
            "wasm/kotlin-rec-group/module.wasm",
        ))
        .unwrap();
        let object = WasmObject::parse(&data).expect("kotlin/wasm rec group fixture should parse");
        assert_eq!(object.kind(), ObjectKind::Library);
        assert_eq!(object.symbols().count(), 1);
    }
}
