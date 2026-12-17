use std::collections::HashSet;
use std::ffi::CString;
use std::fmt;
use std::io::BufWriter;

use goblin::elf::Header;
use scroll::{Pread, Pwrite};
use symbolic_common::{ByteView, Language};
use symbolic_debuginfo::ObjectDebugSession;
use symbolic_debuginfo::dwarf::DwarfErrorKind;
use symbolic_debuginfo::elf::ElfObject;
use symbolic_debuginfo::{
    FileEntry, Function, LineInfo, Object, ObjectKind, ParseObjectOptions, SymbolMap, Type,
    TypeRef, VariableLocation, pe::PeObject,
};
use symbolic_testutils::fixture;

use similar_asserts::assert_eq;

type Error = Box<dyn std::error::Error>;

/// Helper to create neat snapshots for symbol tables.
struct SymbolsDebug<'a>(&'a SymbolMap<'a>);

impl fmt::Debug for SymbolsDebug<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for symbol in self.0.iter() {
            writeln!(
                f,
                "{:>16x} {}",
                symbol.address,
                symbol.name().unwrap_or("<unknown>")
            )?;
        }

        Ok(())
    }
}

/// Helper to create neat snapshots for file lists.
struct FilesDebug<'a>(&'a [FileEntry<'a>]);

impl fmt::Debug for FilesDebug<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for file in self.0 {
            writeln!(f, "{}", file.abs_path_str())?;
        }

        Ok(())
    }
}

/// Helper to create neat snapshots for function trees.
struct FunctionsDebug<'data, 'session> {
    session: &'session ObjectDebugSession<'data>,
    functions: &'session [Function<'session>],
    depth: usize,
}

impl<'data, 'session> FunctionsDebug<'data, 'session> {
    fn new(
        session: &'session ObjectDebugSession<'data>,
        functions: &'session [Function<'session>],
    ) -> Self {
        Self {
            session,
            functions,
            depth: 0,
        }
    }
}

impl fmt::Debug for FunctionsDebug<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for function in self.functions {
            writeln!(
                f,
                "\n{:indent$}> {:#x}: {} ({:#x})",
                "",
                function.address,
                function.name,
                function.size,
                indent = self.depth * 2
            )?;

            for line in &function.lines {
                writeln!(
                    f,
                    "{:indent$}  {:#x}: {}:{} ({})",
                    "",
                    line.address,
                    line.file.name_str(),
                    line.line,
                    line.file.dir_str(),
                    indent = self.depth * 2
                )?;
            }

            if !function.variables.is_empty() {
                writeln!(f, "{:indent$}  variables:", "", indent = self.depth * 2)?;
            }

            for variable in &function.variables {
                writeln!(
                    f,
                    "{:indent$}    {} ({})",
                    "",
                    variable.declaration.name,
                    variable.declaration.kind,
                    indent = self.depth * 2
                )?;

                if let Some(ty) = &variable.declaration.ty {
                    writeln!(f, "{:indent$}      type:", "", indent = self.depth * 2)?;
                    write!(
                        f,
                        "{:?}",
                        TypeDebug {
                            session: self.session,
                            ty,
                            depth: self.depth + 4,
                            seen_types: &HashSet::new(),
                        }
                    )?;
                }

                for location in variable.locations(function) {
                    match location.location {
                        VariableLocation::Register { register } => writeln!(
                            f,
                            "{:indent$}      {:#x}..{:#x}: register {register}",
                            "",
                            location.address,
                            location.address.saturating_add(location.size),
                            indent = self.depth * 2
                        )?,
                        VariableLocation::CfaOffset { offset } => writeln!(
                            f,
                            "{:indent$}      {:#x}..{:#x}: cfa {offset:+}",
                            "",
                            location.address,
                            location.address.saturating_add(location.size),
                            indent = self.depth * 2
                        )?,
                        VariableLocation::RegisterOffset { register, offset } => writeln!(
                            f,
                            "{:indent$}      {:#x}..{:#x}: memory at {register} {offset:+}",
                            "",
                            location.address,
                            location.address.saturating_add(location.size),
                            indent = self.depth * 2
                        )?,
                    }
                }
            }

            write!(
                f,
                "{:?}",
                FunctionsDebug {
                    session: self.session,
                    functions: &function.inlinees,
                    depth: self.depth + 1,
                }
            )?;
        }

        Ok(())
    }
}

struct TypeDebug<'data, 'session, 'type_ref> {
    session: &'session ObjectDebugSession<'data>,
    ty: &'type_ref TypeRef,
    depth: usize,
    seen_types: &'type_ref HashSet<TypeRef>,
}

impl fmt::Debug for TypeDebug<'_, '_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let type_ref = self.ty;

        let Some(ty) = self.session.lookup_type(type_ref).unwrap() else {
            return writeln!(f, "{:indent$}> Unknown", "", indent = self.depth * 2);
        };

        let mut seen_types = self.seen_types.clone();
        if !seen_types.insert(type_ref.clone()) {
            let name = match &ty {
                Type::Primitive(ty) => ty.name.as_deref(),
                Type::Pointer(_) | Type::Void | Type::Qualified(_) => None,
                Type::TypeDef(ty) => Some(ty.name.as_ref()),
                Type::StructureType(ty) => ty.name.as_deref(),
            };
            let identifier = name
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{type_ref:?}"));
            return writeln!(
                f,
                "{:indent$}> <cycle: {identifier}>",
                "",
                indent = self.depth * 2
            );
        }

        match ty {
            Type::Void => writeln!(f, "{:indent$}> Void", "", indent = self.depth * 2),
            Type::Primitive(ty) => {
                let name = ty.name.as_deref().unwrap_or("<unknown>");

                let result = match ty.encoding {
                    Some(encoding) => writeln!(
                        f,
                        "{:indent$}> Primitive: {name} ({encoding:?}, {size})",
                        "",
                        size = ty.size,
                        indent = self.depth * 2
                    ),
                    None => writeln!(
                        f,
                        "{:indent$}> Primitive: {name} (<unknown encoding>, {size})",
                        "",
                        size = ty.size,
                        indent = self.depth * 2
                    ),
                };
                if let Some(value_bits) = ty.value_bits {
                    writeln!(
                        f,
                        "{:indent$}  (value: size {}, offset {})",
                        "",
                        value_bits.size,
                        value_bits.offset,
                        indent = self.depth * 2
                    )?;
                }
                result
            }
            Type::Pointer(ty) => {
                writeln!(
                    f,
                    "{:indent$}> Pointer ({size})",
                    "",
                    size = ty.size,
                    indent = self.depth * 2
                )?;
                write!(
                    f,
                    "{:?}",
                    TypeDebug {
                        session: self.session,
                        ty: &ty.pointee,
                        depth: self.depth + 1,
                        seen_types: &seen_types,
                    }
                )
            }
            Type::TypeDef(ty) => {
                writeln!(
                    f,
                    "{:indent$}> TypeDef: {}",
                    "",
                    ty.name,
                    indent = self.depth * 2
                )?;
                write!(
                    f,
                    "{:?}",
                    TypeDebug {
                        session: self.session,
                        ty: &ty.ty,
                        depth: self.depth + 1,
                        seen_types: &seen_types,
                    }
                )
            }
            Type::StructureType(ty) => {
                let name = ty.name.as_deref().unwrap_or("<anonymous>");

                write!(
                    f,
                    "{:indent$}> Structure: {name}",
                    "",
                    indent = self.depth * 2
                )?;
                match ty.size {
                    Some(size) => writeln!(f, " ({size})"),
                    None => writeln!(f, " (<unknown size>)"),
                }?;

                for base in &ty.base_classes {
                    let indent = (self.depth + 1) * 2;
                    match base.offset {
                        Some(offset) => writeln!(f, "{:indent$}> Base class (offset {offset})", ""),
                        None => writeln!(f, "{:indent$}> Base class", ""),
                    }?;
                    write!(
                        f,
                        "{:?}",
                        TypeDebug {
                            session: self.session,
                            ty: &base.ty,
                            depth: self.depth + 2,
                            seen_types: &seen_types,
                        }
                    )?;
                }

                for member in &ty.members {
                    let name = member.name.as_deref().unwrap_or("<anonymous>");

                    write!(
                        f,
                        "{:indent$}> Member: {name}",
                        "",
                        indent = (self.depth + 1) * 2
                    )?;
                    match (member.offset, member.size) {
                        (Some(off), Some(size)) => writeln!(f, " (offset {off}, size {size})"),
                        (Some(off), None) => writeln!(f, " (offset {off})"),
                        (None, Some(size)) => writeln!(f, " (size {size})"),
                        (None, None) => writeln!(f),
                    }?;
                    write!(
                        f,
                        "{:?}",
                        TypeDebug {
                            session: self.session,
                            ty: &member.ty,
                            depth: self.depth + 2,
                            seen_types: &seen_types,
                        }
                    )?;
                }

                Ok(())
            }
            Type::Qualified(ty) => {
                let qualifiers: Vec<_> = ty
                    .qualifiers
                    .iter_names()
                    .map(|(name, _)| name.to_lowercase())
                    .collect();
                writeln!(
                    f,
                    "{:indent$}> Qualified: {}",
                    "",
                    qualifiers.join(" "),
                    indent = self.depth * 2
                )?;
                write!(
                    f,
                    "{:?}",
                    TypeDebug {
                        session: self.session,
                        ty: &ty.ty,
                        depth: self.depth + 1,
                        seen_types: &seen_types,
                    }
                )
            }
        }
    }
}

fn check_functions<'a, 'data>(functions: &'a [Function<'data>]) -> Vec<&'a LineInfo<'data>> {
    let mut all_lines = Vec::new();
    for f in functions {
        let mut line_iter = f.lines.iter();
        if let Some(first_line) = line_iter.next() {
            all_lines.push(first_line);
            let mut prev_line_start = first_line.address;
            let mut prev_line_end = first_line.size.map(|size| first_line.address + size);
            for line in line_iter {
                all_lines.push(line);
                assert!(line.address >= prev_line_start, "Unordered line");
                if let Some(prev_line_end) = prev_line_end {
                    assert!(line.address >= prev_line_end, "Overlapping line");
                }
                prev_line_start = line.address;
                prev_line_end = line.size.map(|size| line.address + size);
            }
        }

        let mut inlinee_lines = check_functions(&f.inlinees);
        inlinee_lines.sort_by_key(|line| line.address);
        let mut inlinee_line_iter = inlinee_lines.iter();
        if let Some(first_line) = inlinee_line_iter.next() {
            let mut prev_line_start = first_line.address;
            let mut prev_line_end = first_line.size.map(|size| first_line.address + size);
            for line in inlinee_line_iter {
                assert!(
                    line.address >= prev_line_start,
                    "Unordered line among sibling inlinees"
                );
                if let Some(prev_line_end) = prev_line_end {
                    assert!(
                        line.address >= prev_line_end,
                        "Overlapping line among sibling inlinees"
                    );
                }
                prev_line_start = line.address;
                prev_line_end = line.size.map(|size| line.address + size);
            }
        }
    }
    all_lines
}

#[test]
fn test_breakpad() -> Result<(), Error> {
    // Using the windows version here since it contains all record kinds
    let view = ByteView::open(fixture("windows/crash.sym"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    Breakpad(
        BreakpadObject {
            code_id: Some(
                CodeId(5ab380779000),
            ),
            debug_id: DebugId {
                uuid: "3249d99d-0c40-4931-8610-f4e4fb0b6936",
                appendix: 1,
            },
            arch: X86,
            name: "crash.pdb",
            has_symbols: true,
            has_debug_info: true,
            has_unwind_info: true,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_breakpad_symbols() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.sym"))?;
    let object = Object::parse(&view)?;

    let symbols = object.symbol_map();
    insta::assert_debug_snapshot!("breakpad_symbols", SymbolsDebug(&symbols));

    Ok(())
}

#[test]
fn test_breakpad_files() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.sym"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 147);
    insta::assert_debug_snapshot!("breakpad_files", FilesDebug(&files[..10]));

    Ok(())
}

#[test]
fn test_breakpad_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.sym"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    check_functions(&functions);
    insta::assert_debug_snapshot!(
        "breakpad_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    Ok(())
}

#[test]
fn test_breakpad_functions_mac_with_inlines() -> Result<(), Error> {
    let view = ByteView::open(fixture("macos/crash.inlines.sym"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    check_functions(&functions);
    insta::assert_debug_snapshot!(
        "breakpad_functions_mac_with_inlines",
        FunctionsDebug::new(&session, &functions[..10])
    );

    Ok(())
}

#[test]
fn test_elf_executable() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/crash"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    Elf(
        ElfObject {
            code_id: Some(
                CodeId(f1c3bcc0279865fe3058404b2831d9e64135386c),
            ),
            debug_id: DebugId {
                uuid: "c0bcc3f1-9827-fe65-3058-404b2831d9e6",
                appendix: 0,
            },
            arch: Amd64,
            kind: Executable,
            load_address: 0x400000,
            has_symbols: true,
            has_debug_info: false,
            has_unwind_info: true,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_elf_build_id_from_note_section() -> Result<(), Error> {
    let mut data = std::fs::read(fixture("linux/crash"))?;
    let code_id = ElfObject::parse(&data)?.code_id().unwrap();

    // Hide all program headers, where the `code_id` is parsed from, on second lookup the code id
    // must now be parsed from the notes section.
    let mut header: Header = data.pread(0)?;
    header.e_phnum = 0;
    data.pwrite(header, 0)?;

    let object = ElfObject::parse(&data)?;
    assert!(!object.is_malformed());
    assert_eq!(object.code_id(), Some(code_id));
    Ok(())
}

#[test]
fn test_elf_debug() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/crash.debug"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    Elf(
        ElfObject {
            code_id: Some(
                CodeId(f1c3bcc0279865fe3058404b2831d9e64135386c),
            ),
            debug_id: DebugId {
                uuid: "c0bcc3f1-9827-fe65-3058-404b2831d9e6",
                appendix: 0,
            },
            arch: Amd64,
            kind: Debug,
            load_address: 0x400000,
            has_symbols: true,
            has_debug_info: true,
            has_unwind_info: false,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_elf_split_debug_info_empty_eh_frame_section() -> Result<(), Error> {
    let code = ByteView::open(fixture("linux/arm32/empty-eh-frame/executable"))?;
    let debug = ByteView::open(fixture("linux/arm32/empty-eh-frame/debuginfo"))?;
    let code = Object::parse(&code)?;
    let debug = Object::parse(&debug)?;

    assert_eq!(code.kind(), ObjectKind::Library);
    assert_eq!(debug.kind(), ObjectKind::Debug);
    assert_eq!(code.debug_id(), debug.debug_id());
    assert!(!code.has_unwind_info());
    assert!(debug.has_unwind_info());

    Ok(())
}

#[test]
fn test_elf_dynsyms() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/dynsyms_only"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    Elf(
        ElfObject {
            code_id: Some(
                CodeId(b931c4fbd186e551bb617b3807d594b9064f5cac),
            ),
            debug_id: DebugId {
                uuid: "fbc431b9-86d1-51e5-bb61-7b3807d594b9",
                appendix: 0,
            },
            arch: Amd64,
            kind: Debug,
            load_address: 0x0,
            has_symbols: true,
            has_debug_info: false,
            has_unwind_info: false,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_elf_symbols() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/crash.debug"))?;
    let object = Object::parse(&view)?;

    let symbols = object.symbol_map();
    insta::assert_debug_snapshot!("elf_symbols", SymbolsDebug(&symbols));

    let view = ByteView::open(fixture("linux/dynsyms_only"))?;
    let object = Object::parse(&view)?;

    let symbols = object.symbol_map();
    insta::assert_debug_snapshot!(SymbolsDebug(&symbols), @r"
    690 __vdso_gettimeofday
    9e0 __vdso_time
    a10 clock_gettime
    e30 clock_getres
    e90 __vdso_getcpu
    ec0 __vdso_sgx_enter_enclave
    ");

    Ok(())
}

#[test]
fn test_elf_files() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/crash.debug"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 1012);
    insta::assert_debug_snapshot!("elf_files", FilesDebug(&files[..10]));

    let view = ByteView::open(fixture("linux/crash.debug-zlib"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 1012);
    insta::assert_debug_snapshot!("elf_files", FilesDebug(&files[..10]));

    let view = ByteView::open(fixture("linux/crash.debug-zstd"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 1012);
    insta::assert_debug_snapshot!("elf_files", FilesDebug(&files[..10]));

    Ok(())
}

#[test]
fn test_elf_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/crash.debug"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    insta::assert_debug_snapshot!(
        "elf_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    let view = ByteView::open(fixture("linux/crash.debug-zlib"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    insta::assert_debug_snapshot!(
        "elf_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    let view = ByteView::open(fixture("linux/crash.debug-zstd"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    insta::assert_debug_snapshot!(
        "elf_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    Ok(())
}

#[test]
fn test_elf_variables() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/variables/variables"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;

    // The out-of-line copy and the inline instance both inherit the parameter
    // from the same abstract DIE. Each still owns its own location expression.
    let standalone = functions
        .iter()
        .find(|f| f.name.as_str() == "_Z7inlinedi")
        .unwrap();
    let inline = functions
        .iter()
        .flat_map(|f| &f.inlinees)
        .find(|f| f.name.as_str() == "_Z7inlinedi")
        .unwrap();
    assert_eq!(standalone.variables[0].declaration.name, "param");
    assert!(std::sync::Arc::ptr_eq(
        &standalone.variables[0].declaration,
        &inline.variables[0].declaration,
    ));

    insta::assert_debug_snapshot!("elf_variables", FunctionsDebug::new(&session, &functions));

    Ok(())
}

#[test]
fn test_elf_variables_opt() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/variables/variables_opt"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;

    insta::assert_debug_snapshot!(
        "elf_variables_opt",
        FunctionsDebug::new(&session, &functions)
    );

    Ok(())
}

fn elf_debug_crc() -> Result<u32, Error> {
    Ok(u32::from_str_radix(
        std::fs::read_to_string(fixture("linux/elf_debuglink/gen/debug_info.txt.crc"))?.trim(),
        16,
    )?)
}

fn check_debug_info(filename: &'static str, debug_info: &'static str) -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/elf_debuglink/gen/".to_owned() + filename))?;

    let object = ElfObject::parse(&view)?;

    let debug_link = object
        .debug_link()
        .map_err(|err| err.kind)?
        .expect("debug link not found");

    assert_eq!(debug_link.filename(), CString::new(debug_info)?.as_c_str(),);
    assert_eq!(debug_link.crc(), elf_debug_crc()?);

    Ok(())
}

#[test]
fn test_elf_debug_link() -> Result<(), Error> {
    check_debug_info("elf_with_debuglink", "debug_info.txt")
}

#[test]
fn test_elf_debug_link_none() -> Result<(), Error> {
    let view = ByteView::open(fixture("linux/elf_debuglink/gen/elf_without_debuglink"))?;

    let object = ElfObject::parse(&view)?;

    let debug_link = object.debug_link().map_err(|err| err.kind)?;
    assert!(debug_link.is_none(), "debug link unexpectedly found");

    Ok(())
}

#[test]
// Test that the size of the debug_info filename doesn't influence the result.
fn test_elf_debug_link_padding() -> Result<(), Error> {
    check_debug_info("elf_with1_debuglink", "debug_info1.txt")?;
    check_debug_info("elf_with12_debuglink", "debug_info12.txt")?;
    check_debug_info("elf_with123_debuglink", "debug_info123.txt")
}

#[test]
// Test with a compressed gnu_debuglink section. This exerts the "Owned" path of the code,
// while without compression the "Borrowed" is exerted.
fn test_elf_debug_link_compressed() -> Result<(), Error> {
    check_debug_info("elf_with_compressed_debuglink", "debug_info.txt")
}

#[test]
fn test_elf_compressed_gnu() {
    let view = ByteView::open(fixture("regression/elf_compressed_gnu")).unwrap();
    let mut opts = ParseObjectOptions::default();

    let object = ElfObject::parse_with_opts(&view, opts).unwrap();

    // Opening the session fails because the debuginfo section isn't actually valid.
    assert!(
        object
            .debug_session()
            .is_err_and(|err| err.kind() == DwarfErrorKind::CorruptedData)
    );

    opts.max_decompressed_section_size = Some(5);
    let object = ElfObject::parse_with_opts(&view, opts).unwrap();

    // Opening the session succeeds now because the broken section isn't read.
    assert!(object.debug_session().is_ok());
}

#[test]
fn test_elf_compressed_shf() {
    let view = ByteView::open(fixture("regression/elf_compressed_shf")).unwrap();
    let mut opts = ParseObjectOptions::default();

    let object = ElfObject::parse_with_opts(&view, opts).unwrap();

    // Opening the session fails because the debuginfo section isn't actually valid.
    assert!(
        object
            .debug_session()
            .is_err_and(|err| err.kind() == DwarfErrorKind::CorruptedData)
    );

    opts.max_decompressed_section_size = Some(5);
    let object = ElfObject::parse_with_opts(&view, opts).unwrap();

    // Opening the session succeeds now because the broken section isn't read.
    assert!(object.debug_session().is_ok());
}

#[test]
fn test_mach_executable() -> Result<(), Error> {
    let view = ByteView::open(fixture("macos/crash"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    MachO(
        MachObject {
            code_id: Some(
                CodeId(67e9247c814e392ba027dbde6748fcbf),
            ),
            debug_id: DebugId {
                uuid: "67e9247c-814e-392b-a027-dbde6748fcbf",
                appendix: 0,
            },
            arch: Amd64,
            kind: Executable,
            load_address: 0x100000000,
            has_symbols: true,
            has_debug_info: false,
            has_unwind_info: true,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_mach_dsym() -> Result<(), Error> {
    let view = ByteView::open(fixture("macos/crash.dSYM/Contents/Resources/DWARF/crash"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    MachO(
        MachObject {
            code_id: Some(
                CodeId(67e9247c814e392ba027dbde6748fcbf),
            ),
            debug_id: DebugId {
                uuid: "67e9247c-814e-392b-a027-dbde6748fcbf",
                appendix: 0,
            },
            arch: Amd64,
            kind: Debug,
            load_address: 0x100000000,
            has_symbols: true,
            has_debug_info: true,
            has_unwind_info: false,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_mach_symbols() -> Result<(), Error> {
    let view = ByteView::open(fixture("macos/crash"))?;
    let object = Object::parse(&view)?;

    let symbols = object.symbol_map();
    insta::assert_debug_snapshot!("mach_symbols", SymbolsDebug(&symbols));

    Ok(())
}

#[test]
fn test_mach_files() -> Result<(), Error> {
    let view = ByteView::open(fixture("macos/crash.dSYM/Contents/Resources/DWARF/crash"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 554);
    insta::assert_debug_snapshot!("mach_files", FilesDebug(&files[..10]));

    Ok(())
}

/// The linker folds functions with identical code into one body, which leaves several symbols at
/// the same address. The function name must then come from the DWARF of the kept body, so that it
/// matches the line records, rather than from whichever symbol the symbol table lists first.
#[test]
fn test_mach_folded_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture(
        "macos/folded_functions/folded_functions.dSYM/Contents/Resources/DWARF/folded_functions",
    ))?;
    let object = Object::parse(&view)?;

    // The symbol table alone names the folded body after the other function.
    let symbol_map = object.symbol_map();
    let first_symbol = symbol_map.lookup_exact(0x340).expect("folded symbol");
    assert_eq!(first_symbol.name(), Some("folded_second"));

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    let folded = functions
        .iter()
        .find(|function| function.address == 0x340)
        .expect("folded function");

    assert_eq!(folded.name.as_str(), "folded_first");
    assert_eq!(folded.lines[0].line, 5);

    Ok(())
}

#[test]
fn test_mach_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture("macos/crash.dSYM/Contents/Resources/DWARF/crash"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    check_functions(&functions);
    insta::assert_debug_snapshot!(
        "mach_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    Ok(())
}

#[test]
fn test_pe_32() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.exe"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    Pe(
        PeObject {
            code_id: Some(
                CodeId(5ab380779000),
            ),
            debug_id: DebugId {
                uuid: "3249d99d-0c40-4931-8610-f4e4fb0b6936",
                appendix: 1,
            },
            debug_file_name: Some(
                "C:\\projects\\breakpad-tools\\windows\\Release\\crash.pdb",
            ),
            arch: X86,
            kind: Executable,
            load_address: 0x400000,
            has_symbols: false,
            has_debug_info: false,
            has_unwind_info: false,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_pe_64() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/CrashWithException.exe"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    Pe(
        PeObject {
            code_id: Some(
                CodeId(5c9e09599000),
            ),
            debug_id: DebugId {
                uuid: "f535c5fb-2ae8-4bb8-aa20-6c30be566c5a",
                appendix: 1,
            },
            debug_file_name: Some(
                "C:\\Users\\sentry\\source\\repos\\CrashWithException\\x64\\Release\\CrashWithException.pdb",
            ),
            arch: Amd64,
            kind: Executable,
            load_address: 0x140000000,
            has_symbols: false,
            has_debug_info: false,
            has_unwind_info: true,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

// Tests for PE's containing DWARF debug info
#[test]
fn test_pe_dwarf_symbols() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/hello-dwarf.exe"))?;
    let object = Object::parse(&view)?;

    let symbols = object.symbol_map();
    insta::assert_debug_snapshot!("pe_dwarf_symbols", SymbolsDebug(&symbols));

    Ok(())
}

#[test]
fn test_pe_dwarf_files() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/hello-dwarf.exe"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 195);
    insta::assert_debug_snapshot!("pe_dwarf_files", FilesDebug(&files[..10]));

    Ok(())
}

#[test]
fn test_pe_dwarf_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/hello-dwarf.exe"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    insta::assert_debug_snapshot!(
        "pe_dwarf_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    Ok(())
}

#[test]
fn test_pe_dwarf_msys2_qglib() -> Result<(), Error> {
    // Regression test for stripped MSYS2 PE debug companions that carry DWARF info.
    let compressed = std::fs::read(fixture("windows/msys2-qglib.debug.zst"))?;
    let buffer = zstd::stream::decode_all(&compressed[..])?;

    let view = ByteView::from_vec(buffer);
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!("pe_dwarf_msys2_qglib", object);

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    insta::assert_debug_snapshot!(
        "pe_dwarf_msys2_qglib_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    Ok(())
}

#[test]
fn test_pe_embedded_ppdb() -> Result<(), Error> {
    {
        let view = ByteView::open(fixture("windows/Sentry.Samples.Console.Basic.dll"))?;
        let pe = PeObject::parse(&view).unwrap();
        let embedded_ppdb = pe.embedded_ppdb()?;
        assert!(embedded_ppdb.is_none());
    }
    {
        let view = ByteView::open(fixture(
            "windows/Sentry.Samples.Console.Basic-embedded-ppdb.dll",
        ))?;
        let pe = PeObject::parse(&view).unwrap();

        let embedded_ppdb = pe.embedded_ppdb().unwrap().unwrap();
        assert_eq!(embedded_ppdb.get_size(), 10540);

        let mut buf = Vec::new();
        embedded_ppdb.decompress_to(&mut buf)?;
        assert_eq!(&buf[15..25], "\0PDB v1.0\0".as_bytes());

        let tmp_file = tempfile::tempfile()?;
        embedded_ppdb.decompress_to(BufWriter::new(&tmp_file))?;
        let file_buf = ByteView::map_file(tmp_file)?;
        assert_eq!(buf, file_buf.as_slice());
    }
    Ok(())
}

#[test]
fn test_pdb() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.pdb"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    Pdb(
        PdbObject {
            debug_id: DebugId {
                uuid: "3249d99d-0c40-4931-8610-f4e4fb0b6936",
                appendix: 1,
            },
            arch: X86,
            load_address: 0x0,
            has_symbols: true,
            has_debug_info: true,
            has_unwind_info: true,
            is_malformed: false,
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_pdb_symbols() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.pdb"))?;
    let object = Object::parse(&view)?;

    let symbols = object.symbol_map();
    insta::assert_debug_snapshot!("pdb_symbols", SymbolsDebug(&symbols));

    Ok(())
}

#[test]
fn test_pdb_files() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.pdb"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 967);
    insta::assert_debug_snapshot!("pdb_files", FilesDebug(&files[..10]));

    Ok(())
}

#[test]
fn test_pdb_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/crash.pdb"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    check_functions(&functions);
    insta::assert_debug_snapshot!(
        "pdb_functions",
        FunctionsDebug::new(&session, &functions[..10])
    );

    Ok(())
}

#[test]
fn test_pdb_anonymous_namespace() -> Result<(), Error> {
    // Regression test for ?A0x<hash> namespaces

    let view = ByteView::open(fixture("windows/crash.pdb"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let main_function = session
        .functions()
        .filter_map(|f| f.ok())
        .find(|f| f.address == 0x2910)
        .expect("main function at 0x2910");

    let start_function = main_function
        .inlinees
        .iter()
        .find(|f| f.address == 0x2a3d)
        .expect("start function at 0x2a3d");

    // was: "?A0xc3a0617d::start"
    assert_eq!(start_function.name, "`anonymous namespace'::start()");

    Ok(())
}

#[test]
fn test_ppdb() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/portable.pdb"))?;
    let object = Object::parse(&view)?;

    insta::assert_debug_snapshot!(object, @r#"
    PortablePdb(
        PortablePdbObject {
            portable_pdb: PortablePdb {
                header: Header {
                    signature: 1112167234,
                    major_version: 1,
                    minor_version: 1,
                    version_length: 12,
                },
                version_string: "PDB v1.0",
                header2: HeaderPart2 {
                    flags: 0,
                    streams: 6,
                },
                has_pdb_stream: true,
                has_table_stream: true,
                has_string_stream: true,
                has_us_stream: true,
                has_blob_stream: true,
                has_guid_stream: true,
            },
        },
    )
    "#);

    Ok(())
}

#[test]
fn test_ppdb_symbols() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/portable.pdb"))?;
    let object = Object::parse(&view)?;

    let symbols = object.symbol_map();
    assert_eq!(symbols.len(), 0); // not implemented

    Ok(())
}

#[test]
fn test_ppdb_files() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/portable.pdb"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let files = session.files().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(files.len(), 4);
    insta::assert_debug_snapshot!("ppdb_files", FilesDebug(&files));

    Ok(())
}

#[test]
fn test_ppdb_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture("windows/portable.pdb"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let functions = session.functions().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(functions.len(), 0); // not implemented

    Ok(())
}

#[test]
fn test_ppdb_has_sources() -> Result<(), Error> {
    {
        let view = ByteView::open(fixture("windows/portable.pdb"))?;
        let object = Object::parse(&view)?;
        assert_eq!(object.has_sources(), false);
    }
    {
        let view = ByteView::open(fixture("windows/Sentry.Samples.Console.Basic.pdb"))?;
        let object = Object::parse(&view)?;
        assert_eq!(object.has_sources(), true);
    }
    {
        let view = ByteView::open(fixture("android/Sentry.Samples.Maui.pdb"))?;
        let object = Object::parse(&view)?;
        assert_eq!(object.has_sources(), true);
    }
    {
        // This one has only source links, no embedded sources.
        let view = ByteView::open(fixture("windows/source-links-only.pdb"))?;
        let object = Object::parse(&view)?;
        assert_eq!(object.has_sources(), true);
    }
    Ok(())
}

#[test]
fn test_ppdb_source_by_path() -> Result<(), Error> {
    {
        let view = ByteView::open(fixture("windows/portable.pdb"))?;
        let object = Object::parse(&view)?;

        let session = object.debug_session()?;
        let source = session.source_by_path("foo/bar.cs").unwrap();
        assert!(source.is_none());
    }

    {
        let view = ByteView::open(fixture("windows/Sentry.Samples.Console.Basic.pdb"))?;
        let object = Object::parse(&view)?;

        let session = object.debug_session()?;
        let source = session
            .source_by_path(
                "C:\\dev\\sentry-dotnet\\samples\\Sentry.Samples.Console.Basic\\Program.cs",
            )
            .unwrap();
        let source = source.unwrap();
        assert_eq!(source.contents().unwrap().len(), 204);
    }

    Ok(())
}

#[test]
fn test_ppdb_source_by_path_size_limit() {
    let mut opts = ParseObjectOptions::default();
    opts.max_decompressed_embedded_source_size = Some(200);

    let view = ByteView::open(fixture("windows/Sentry.Samples.Console.Basic.pdb")).unwrap();
    let object = Object::parse_with_opts(&view, opts).unwrap();

    let session = object.debug_session().unwrap();
    session
        .source_by_path("C:\\dev\\sentry-dotnet\\samples\\Sentry.Samples.Console.Basic\\Program.cs")
        .unwrap_err();
}

#[test]
fn test_ppdb_source_links() -> Result<(), Error> {
    let view = ByteView::open(fixture("ppdb-sourcelink-sample/ppdb-sourcelink-sample.pdb"))?;
    let object = Object::parse(&view)?;
    let session = object.debug_session()?;

    let known_embedded_sources = [
        ".NETStandard,Version=v2.0.AssemblyAttributes.cs",
        "ppdb-sourcelink-sample.AssemblyInfo.cs",
    ];

    // Testing this is simple because there's just one prefix rule in this PPDB.
    let src_prefix = "C:\\dev\\symbolic\\";
    let url_prefix = "https://raw.githubusercontent.com/getsentry/symbolic/9f7ceefc29da4c45bc802751916dbb3ea72bf08f/";

    for file in session.files() {
        let file = file.unwrap();

        let source = session.source_by_path(&file.path_str()).unwrap().unwrap();
        if let Some(text) = source.contents() {
            assert!(known_embedded_sources.contains(&file.name_str().as_ref()));
            assert!(!text.is_empty());
        } else if let Some(url) = source.url() {
            // testing this is simple because there's just one prefix rule in this PPDB.
            let expected = file
                .path_str()
                .replace(src_prefix, url_prefix)
                .replace('\\', "/");
            assert_eq!(url, expected);
        } else {
            unreachable!();
        }
    }

    assert!(session.source_by_path("c:/non/existent/path.cs")?.is_none());
    Ok(())
}

#[test]
fn test_wasm_symbols() -> Result<(), Error> {
    let view = ByteView::open(fixture("wasm/simple.wasm"))?;
    let object = Object::parse(&view)?;

    assert_eq!(
        object.debug_id(),
        "bda18fd8-5d4a-4eb8-9302-2d6bfad846b1".parse().unwrap()
    );
    assert_eq!(
        object.code_id(),
        Some("bda18fd85d4a4eb893022d6bfad846b1".into())
    );

    let symbols = object.symbol_map();
    insta::assert_debug_snapshot!("wasm_symbols", SymbolsDebug(&symbols));

    Ok(())
}

#[test]
fn test_wasm_local_symbol_after_function_import() -> Result<(), Error> {
    for import_kind in [0x00, 0x20] {
        // Both ordinary (0x00) and exact (0x20) function imports occupy index 0.
        let wasm = [
            &b"\0asm\x01\0\0\0"[..],                    // WebAssembly header
            b"\x01\x04\x01\x60\0\0",                    // One () -> () function type
            b"\x02\x07\x01\x01m\x01f",                  // Import "m"."f"
            &[import_kind, 0],                          // Import kind and type index
            b"\x03\x02\x01\0",                          // One local function of type 0
            b"\x0a\x04\x01\x02\0\x0b",                  // One empty function body
            b"\0\x0f\x04name\x01\x08\x01\x01\x05local", // Name function index 1
        ]
        .concat();

        let object = Object::parse(&wasm)?;
        let symbols = object.symbol_map();
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].name.as_deref(), Some("local"));
    }
    Ok(())
}

#[test]
fn test_wasm_line_program() -> Result<(), Error> {
    let view = ByteView::open(fixture("wasm/simple.wasm"))?;
    let object = Object::parse(&view)?;

    let session = object.debug_session()?;
    let main_function = session
        .functions()
        .filter_map(|f| f.ok())
        .find(|f| f.address == 0x8b)
        .expect("main function at 0x8b");

    assert_eq!(main_function.name, "internal_func");

    Ok(())
}

#[test]
fn test_wasm_functions() -> Result<(), Error> {
    let view = ByteView::open(fixture("wasm/emscripten/index.wasm"))?;
    let object = Object::parse(&view)?;
    assert_eq!(
        object.debug_id(),
        "da03eb5d-63d7-50fa-ab0f-b8e7cc12a1c3".parse().unwrap()
    );

    let session = object.debug_session().unwrap();
    let r = session.functions().collect::<Vec<_>>();

    insta::assert_debug_snapshot!(r);

    Ok(())
}

fn find_functions_by_name<'a>(functions: &'a [Function<'a>], name: &str) -> Vec<&'a Function<'a>> {
    let mut result = Vec::new();
    for f in functions {
        if f.name.as_str() == name {
            result.push(f);
        }
        result.extend(find_functions_by_name(&f.inlinees, name));
    }
    result
}

#[test]
fn test_lto_language_detection() -> Result<(), Error> {
    // libjemalloc is compiled as C but LTO creates artificial CUs with DW_LANG_C_plus_plus.
    // The fix follows DW_AT_abstract_origin cross-unit to find the true source language.
    let view = ByteView::open(fixture("linux/libjemalloc.so.debug"))?;
    let object = Object::parse(&view)?;
    let session = object.debug_session()?;

    let functions: Vec<_> = session.functions().filter_map(|f| f.ok()).collect();

    for name in &["je_tcache_arena_associate", "malloc_mutex_trylock_final"] {
        let matches = find_functions_by_name(&functions, name);
        assert!(!matches.is_empty(), "{name} should be found");
        for func in matches {
            assert_eq!(func.name.language(), Language::C, "{name} should be C");
        }
    }

    Ok(())
}

#[test]
fn test_cross_language_lto_inlinee_language() -> Result<(), Error> {
    // cross_lang_lto is a Rust binary that inlines a C function (my_add) via LTO.
    // The inlinee should be detected as C, not Rust.
    let view = ByteView::open(fixture("linux/cross_language_lto.debug"))?;
    let object = Object::parse(&view)?;
    let session = object.debug_session()?;

    let functions: Vec<_> = session.functions().filter_map(|f| f.ok()).collect();
    let matches = find_functions_by_name(&functions, "my_add");
    assert!(!matches.is_empty(), "my_add should be found as an inlinee");
    for func in matches {
        assert_eq!(func.name.language(), Language::C, "my_add should be C");
    }

    Ok(())
}

#[test]
fn test_elf_lexical_blocks() -> Result<(), Error> {
    let data = ByteView::open(fixture("linux/variables/blocks"))?;
    let object = Object::parse(&data)?;
    let session = object.debug_session()?;
    let function = session.functions().next().unwrap()?;
    let names = |offset| {
        function
            .variables_at(function.address + offset)
            .map(|v| &*v.declaration.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(0), ["x"]);
    assert_eq!(names(0x19), ["x", "first"]);
    assert_eq!(names(0x2c), ["x", "second"]);
    assert_eq!(names(0x3d), ["x"]);
    assert!(names(function.size).is_empty());
    let first = &function.variables[1];
    assert!(matches!(
        first.locations,
        symbolic_debuginfo::VariableLocations::Scope(_)
    ));
    let location = first.locations(&function).next().unwrap();
    assert_eq!(location.address, function.address + 0x19);
    assert_eq!(location.size, 0x13);
    Ok(())
}
