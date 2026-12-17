use std::{borrow::Cow, fmt::Write as _, io::Cursor};

use symbolic_common::ByteView;
use symbolic_debuginfo::{Object, Symbol};
use symbolic_symcache::{FunctionsDebug, SymCache, SymCacheConverter};
use symbolic_testutils::fixture;

type Error = Box<dyn std::error::Error>;

fn serialize_fixture(path: &str, with_variables: bool) -> Result<Vec<u8>, Error> {
    let buffer = ByteView::open(fixture(path))?;
    let object = Object::parse(&buffer)?;

    let mut symcache = Vec::new();
    let mut converter = SymCacheConverter::new();
    converter.set_collect_variables(with_variables);
    converter.process_object(&object)?;
    converter.serialize(&mut Cursor::new(&mut symcache))?;
    Ok(symcache)
}

#[test]
fn test_write_header_linux() -> Result<(), Error> {
    let buffer = serialize_fixture("linux/crash.debug", false)?;

    #[cfg(target_endian = "little")]
    {
        assert!(buffer.starts_with(b"SYMC"));
    }

    let symcache = SymCache::parse(&buffer)?;
    insta::assert_debug_snapshot!(symcache, @r#"
    SymCache {
        version: 9,
        debug_id: DebugId {
            uuid: "c0bcc3f1-9827-fe65-3058-404b2831d9e6",
            appendix: 0,
        },
        arch: Amd64,
        files: 55,
        functions: 697,
        source_locations: 8431,
        ranges: 6975,
        string_bytes: 49877,
    }
    "#);

    Ok(())
}

#[test]
fn test_write_functions_linux() -> Result<(), Error> {
    let buffer = serialize_fixture("linux/crash.debug", false)?;
    let symcache = SymCache::parse(&buffer)?;
    insta::assert_debug_snapshot!("functions_linux", FunctionsDebug(&symcache));

    Ok(())
}

#[test]
fn test_write_header_macos() -> Result<(), Error> {
    let buffer = serialize_fixture("macos/crash.dSYM/Contents/Resources/DWARF/crash", false)?;
    let symcache = SymCache::parse(&buffer)?;
    insta::assert_debug_snapshot!(symcache, @r#"
    SymCache {
        version: 9,
        debug_id: DebugId {
            uuid: "67e9247c-814e-392b-a027-dbde6748fcbf",
            appendix: 0,
        },
        arch: Amd64,
        files: 36,
        functions: 639,
        source_locations: 7382,
        ranges: 5965,
        string_bytes: 40958,
    }
    "#);

    Ok(())
}

#[test]
fn test_write_functions_macos() -> Result<(), Error> {
    let buffer = serialize_fixture("macos/crash.dSYM/Contents/Resources/DWARF/crash", false)?;
    let symcache = SymCache::parse(&buffer)?;
    insta::assert_debug_snapshot!("functions_macos", FunctionsDebug(&symcache));

    Ok(())
}

// Tests that functions with identical names, compilation directories, and languages but different
// entry_pcs have separate, distinct entries in the symcache. The specific use case generating this
// is two identically-named static C functions nestled in two different files sharing a common
// compilation directory. See the overlapping_funcs directory in sentry-testutils for related files.
#[test]
fn test_write_functions_overlapping_funcs() -> Result<(), Error> {
    let buffer = serialize_fixture(
        "macos/overlapping_funcs.dSYM/Contents/Resources/DWARF/overlapping_funcs",
        false,
    )?;
    let symcache = SymCache::parse(&buffer)?;
    insta::assert_debug_snapshot!("overlapping_funcs", FunctionsDebug(&symcache));

    Ok(())
}

#[test]
fn test_write_large_symbol_names() -> Result<(), Error> {
    let buffer = serialize_fixture("regression/large_symbol.sym", false)?;
    SymCache::parse(&buffer)?;

    Ok(())
}

/// This tests the fix for the bug described in
/// https://github.com/getsentry/symbolic/issues/284#issue-726898083
#[test]
fn test_lookup_no_lines() -> Result<(), Error> {
    let buffer = serialize_fixture("xul.sym", false)?;
    let symcache = SymCache::parse(&buffer)?;
    let symbols = symcache.lookup(0xc6dd98).collect::<Vec<_>>();

    assert_eq!(symbols.len(), 1);
    let name = symbols[0].function().name();

    assert_eq!(
        name,
        "std::_Func_impl_no_alloc<`lambda at \
        /builds/worker/checkouts/gecko/netwerk/\
        protocol/http/HttpChannelChild.cpp:411:7',void>::_Do_call()"
    );

    Ok(())
}

/// This tests the fix for the bug described in
/// https://github.com/getsentry/symbolic/issues/284#issuecomment-715587454.
#[test]
fn test_lookup_no_size() -> Result<(), Error> {
    let buffer = serialize_fixture("libgallium_dri.sym", false)?;
    let symcache = SymCache::parse(&buffer)?;
    let symbols = symcache.lookup(0x1489adf).collect::<Vec<_>>();

    assert_eq!(symbols.len(), 1);
    let name = symbols[0].function().name();

    assert_eq!(name, "nouveau_drm_screen_create");

    Ok(())
}

/// This tests the fix for the bug described in
/// https://github.com/getsentry/symbolic/issues/285.
#[test]
fn test_lookup_modulo_u16() -> Result<(), Error> {
    let buffer = serialize_fixture("xul2.sym", false)?;
    let symcache = SymCache::parse(&buffer)?;
    let symbols = symcache.lookup(0x3c105a1).collect::<Vec<_>>();

    assert_eq!(symbols.len(), 1);
    let name = symbols[0].function().name();

    assert_eq!(name, "Interpret(JSContext*, js::RunState&)");

    Ok(())
}

/// This tests the fix for the bug described in
/// https://github.com/getsentry/symbolic/issues/646.
#[test]
fn test_lookup_second_line_in_inlinee() -> Result<(), Error> {
    let buffer = serialize_fixture("macos/crash.dSYM/Contents/Resources/DWARF/crash", false)?;
    let symcache = SymCache::parse(&buffer)?;

    // Test an address at the second line of an inlinee.
    let symbols = symcache.lookup(0xd7d).collect::<Vec<_>>();
    assert_eq!(symbols.len(), 2);
    let name = symbols[1].function().name();
    assert_eq!(name, "_ZN15google_breakpad18MinidumpFileWriterD2Ev");

    // Test an address where an inlinee's caller has its second line.
    let symbols = symcache.lookup(0x2dd4).collect::<Vec<_>>();
    assert_eq!(symbols.len(), 5);
    let name = symbols[4].function().name();
    assert_eq!(
        name,
        "_ZN15google_breakpad13DynamicImages18GetExecutableImageEv"
    );

    Ok(())
}

/// This tests the fix for the bug described in
/// https://github.com/getsentry/symbolic/issues/647.
#[test]
fn test_lookup_gap_inlinee() -> Result<(), Error> {
    use symbolic_common::{Language, Name, NameMangling};
    use symbolic_debuginfo::{FileInfo, Function, LineInfo};
    let mut buffer = Vec::new();
    let mut converter = SymCacheConverter::new();

    // Manually add a Function of the right shape. A function like this is theoretically possible
    // to encounter in a PDB file, but it requires the call to inlineeA and inlineeB to be on the
    // same line.
    // The interesting aspect about this function is that inlineeB has a gap, inlineeA sits in that
    // gap, and the "parent line" which covers inlineeB's first chunk also covers the gap.

    converter.process_symbolic_function(&Function {
        address: 0x1000,
        size: 0x30,
        name: Name::new("outer", NameMangling::Unmangled, Language::Rust),
        compilation_dir: b"",
        lines: vec![LineInfo {
            address: 0x1000,
            size: Some(0x30),
            file: FileInfo::from_filename(b"main.rs"),
            line: 5,
        }],
        inlinees: vec![
            Function {
                address: 0x1010,
                size: 0x10,
                name: Name::new("inlineeA", NameMangling::Unmangled, Language::Rust),
                compilation_dir: b"",
                lines: vec![LineInfo {
                    address: 0x1010,
                    size: Some(0x10),
                    file: FileInfo::from_filename(b"main.rs"),
                    line: 20,
                }],
                inlinees: vec![],
                inline: true,
                variables: vec![],
            },
            Function {
                address: 0x1000,
                size: 0x30,
                name: Name::new("inlineeB", NameMangling::Unmangled, Language::Rust),
                compilation_dir: b"",
                lines: vec![
                    LineInfo {
                        address: 0x1000,
                        size: Some(0x10),
                        file: FileInfo::from_filename(b"main.rs"),
                        line: 40,
                    },
                    LineInfo {
                        address: 0x1020,
                        size: Some(0x10),
                        file: FileInfo::from_filename(b"main.rs"),
                        line: 42,
                    },
                ],
                inlinees: vec![],
                inline: true,
                variables: vec![],
            },
        ],
        inline: false,
        variables: vec![],
    });
    converter.serialize(&mut buffer)?;
    let symcache = SymCache::parse(&buffer)?;

    // Test that inlineeA at address 0x1010 was not overwritten by the "remaining parent line"
    // after inlineeB's first line was processed.
    let symbols = symcache.lookup(0x1010).collect::<Vec<_>>();
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].function().name(), "inlineeA");
    assert_eq!(symbols[1].function().name(), "outer");

    Ok(())
}

#[test]
fn test_undecorate_windows_symbols() -> Result<(), Error> {
    let buffer = serialize_fixture("windows/crash.pdb", false)?;
    let symcache = SymCache::parse(&buffer)?;

    let symbols = symcache.lookup(0x3756).collect::<Vec<_>>();
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].function().name(), "malloc");

    Ok(())
}

#[test]
fn test_dont_undecorate_dwarf_function_names() -> Result<(), Error> {
    let buffer = serialize_fixture("windows/hello-dwarf.exe", false)?;
    let symcache = SymCache::parse(&buffer)?;

    let symbols = symcache.lookup(0x1180).collect::<Vec<_>>();
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].function().name(), "__tmainCRTStartup");

    Ok(())
}

/// Tests that the cache is lenient toward adding additional flags at the end.
#[test]
fn test_trailing_marker() -> Result<(), Error> {
    let mut buffer = serialize_fixture("macos/crash.dSYM/Contents/Resources/DWARF/crash", false)?;
    buffer.extend(b"WITH_SYMBOLMAP");

    SymCache::parse(&buffer)?;

    Ok(())
}

/// This test can catch padding in the raw types.
#[test]
fn test_variable_serialization_is_deterministic() -> Result<(), Error> {
    let first = serialize_fixture("linux/crash.debug", true)?;
    let second = serialize_fixture("linux/crash.debug", true)?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn test_empty_variable_sections() -> Result<(), Error> {
    let buffer = serialize_fixture("windows/crash.sym", true)?;
    let symcache = SymCache::parse(&buffer)?;

    insta::assert_debug_snapshot!(symcache, @r#"
    SymCache {
        version: 9,
        debug_id: DebugId {
            uuid: "3249d99d-0c40-4931-8610-f4e4fb0b6936",
            appendix: 1,
        },
        arch: X86,
        files: 36,
        functions: 127,
        source_locations: 805,
        ranges: 805,
        string_bytes: 7118,
        variables: 0,
        variable_frames: 0,
        lexical_blocks: 0,
        variable_declarations: 0,
        variable_locations: 0,
        location_ranges: 0,
        types: 0,
        structure_members: 0,
    }
    "#);

    Ok(())
}

#[test]
fn test_variable_cache_with_trailing_marker() -> Result<(), Error> {
    let mut buffer = serialize_fixture("linux/crash.debug", true)?;
    buffer.extend_from_slice(b"WITH_SYMBOLMAP");
    SymCache::parse(&buffer)?;
    Ok(())
}

/// This really is just a test so we can track changes to the symcache size.
///
/// Any modification to the cache will be visible here and give an idea of how it impacts the size.
/// An increase in size is not necessarily a bad thing.
#[test]
fn test_variable_cache_size() -> Result<(), Error> {
    let no_vars = serialize_fixture("linux/crash.debug", false)?.len() as f64 / 1024.;
    let with_vars = serialize_fixture("linux/crash.debug", true)?.len() as f64 / 1024.;
    let delta = with_vars - no_vars;
    let perc = delta / with_vars * 100.;

    let mut s = String::new();
    writeln!(&mut s, "no variables  : {no_vars:.2} KiB")?;
    writeln!(&mut s, "with variables: {with_vars:.2} KiB")?;
    writeln!(&mut s, "variables     : {delta:.2} KiB ({perc:.2}%)")?;

    insta::assert_snapshot!(s, @r"
    no variables  : 219.95 KiB
    with variables: 434.42 KiB
    variables     : 214.47 KiB (49.37%)
    ");

    Ok(())
}

/// Tests that addresses between functions are unmapped. See
/// <https://github.com/getsentry/symbolic/pull/897>.
#[test]
fn test_lookup_between_functions() {
    // This file is a Python fixture
    let buffer = ByteView::open(
        "../py/tests/res/ext/1.4.1/release/dSYMs/3CD3E3CC-281E-3AF3-84EB-CDE6D56F0559.dSYM/Contents/Resources/DWARF/CrashLibiOS",
    )
    .unwrap();
    let object = Object::parse(&buffer).unwrap();

    let mut buffer = Vec::new();
    let mut converter = SymCacheConverter::new();
    converter.process_object(&object).unwrap();
    converter.serialize(&mut Cursor::new(&mut buffer)).unwrap();
    let symcache = SymCache::parse(&buffer).unwrap();
    // This address is exactly at the end of the function "-[CRLCrashNXPage desc]",
    // which starts at 0x8b0c and has size 0x2c. The next function,
    // "-[CRLCrashStackGuard category]", starts at 0x8b3c.
    //
    // However, there is an entry in the symbol table for "-[CRLCrashNXPage crash]" starting
    // at this address.
    let symbols = symcache.lookup(0x8b38).collect::<Vec<_>>();
    assert_eq!(symbols.len(), 1);

    let function = symbols[0].function();

    assert_eq!(function.name(), "-[CRLCrashNXPage crash]");
    assert_eq!(function.entry_pc(), 0x8b38);
}

#[test]
fn test_high_addr_symbol_does_not_truncate_into_low_ranges() -> Result<(), Error> {
    let mut converter = SymCacheConverter::new();
    // A regular low symbol covering [0x10, 0x40).
    converter.process_symbolic_symbol(&Symbol {
        name: Some(Cow::Borrowed("low")),
        address: 0x10,
        size: 0x30,
    });
    // A symbol living entirely above the u32 address range. Its end marker
    // must not be truncated down into the low symbol's address space.
    converter.process_symbolic_symbol(&Symbol {
        name: Some(Cow::Borrowed("high")),
        address: 0x1_0000_0010,
        size: 0x10,
    });

    let mut symcache = Vec::new();
    converter.serialize(&mut Cursor::new(&mut symcache))?;
    let cache = SymCache::parse(&symcache)?;

    let mut source_locations = cache.lookup(0x20);
    let source_location = source_locations
        .next()
        .ok_or("expected a source location at 0x20")?;
    assert_eq!(source_location.function().name(), "low");
    Ok(())
}

#[test]
fn test_lexical_block_visibility() -> Result<(), Error> {
    let data = serialize_fixture("linux/variables/blocks", true)?;
    let cache = SymCache::parse(&data)?;
    let start = cache
        .functions()
        .find(|f| f.name() == "test")
        .unwrap()
        .entry_pc() as u64;
    let locals = |pc| {
        cache
            .lookup(start + pc)
            .next()
            .unwrap()
            .variables()
            .filter(|v| v.kind() == symbolic_symcache::VariableKind::Local)
            .map(|v| {
                let loc = v.locations().next().unwrap();
                (v.name().unwrap(), loc.address - start, loc.size)
            })
            .collect::<Vec<_>>()
    };
    assert!(locals(0).is_empty());
    assert_eq!(locals(0x19), [("first", 0x19, 0x13)]);
    assert_eq!(locals(0x2c), [("second", 0x2c, 0x11)]);
    assert!(locals(0x3d).is_empty());
    assert!(SymCache::parse(&data[..data.len() - 1]).is_err());
    Ok(())
}

#[test]
fn test_sibling_inline_instances_and_location_lists() -> Result<(), Error> {
    use symbolic_debuginfo::{
        FileInfo, Function, LineInfo, Variable, VariableDeclaration, VariableKind,
        VariableLocation, VariableLocationInfo, VariableLocations,
    };
    let binding = |name: &'static str, locations| Variable {
        declaration: VariableDeclaration {
            name: name.into(),
            ty: None,
            kind: VariableKind::Local,
        }
        .into(),
        scope: None,
        locations,
    };
    let whole = |offset| VariableLocations::Scope(VariableLocation::CfaOffset { offset });
    let copy = |address, offset| VariableLocationInfo {
        address,
        size: 3,
        location: VariableLocation::CfaOffset { offset },
    };
    let frame = |address, size, inline, variables| Function {
        address,
        size,
        inline,
        variables,
        name: if inline { "same" } else { "outer" }.into(),
        compilation_dir: b"",
        lines: vec![LineInfo {
            address,
            size: Some(size),
            file: FileInfo::from_filename(b"a.c"),
            line: 1,
        }],
        inlinees: vec![],
    };
    // All three inline instances share a function index AND a caller line.
    let block = std::sync::Arc::new(symbolic_debuginfo::LexicalScope {
        depth: 1,
        ranges: vec![101..104, 122..125],
    });
    let mut local = binding("local", whole(4));
    local.scope = Some(block);
    let mut outer = frame(
        100,
        30,
        false,
        vec![binding("parent", whole(0)), local.clone(), local],
    );
    outer.inlinees = vec![
        frame(100, 10, true, vec![binding("x", whole(1))]),
        frame(110, 10, true, vec![]),
        frame(
            120,
            10,
            true,
            vec![
                binding(
                    "y",
                    VariableLocations::Ranges(vec![copy(122, 1), copy(123, 2)]),
                ),
                binding("z", VariableLocations::Ranges(vec![copy(125, 3)])),
            ],
        ),
    ];
    let mut converter = SymCacheConverter::new();
    converter.set_collect_variables(true);
    converter.process_symbolic_function(&outer);
    let mut data = Vec::new();
    converter.serialize(&mut data)?;
    let cache = SymCache::parse(&data)?;
    let bindings = |pc| {
        let mut frames = cache.lookup(pc);
        let inline = frames.next().unwrap();
        let parent = frames.next().unwrap();
        let mut parent_vars = parent.variables();
        assert_eq!(parent_vars.next().unwrap().name(), Some("parent"));
        let parts = parent_vars
            .map(|var| {
                let loc = var.locations().next().unwrap();
                (loc.address, loc.size)
            })
            .collect::<Vec<_>>();
        match pc {
            101..104 => assert_eq!(parts, [(101, 3); 2]),
            122..125 => assert_eq!(parts, [(122, 3); 2]),
            _ => assert!(parts.is_empty()),
        }
        inline
            .variables()
            .map(|v| (v.name().unwrap(), v.locations().count()))
            .collect::<Vec<_>>()
    };
    assert_eq!(bindings(101), [("x", 1)]);
    assert_eq!(bindings(109), [("x", 1)]);
    assert!(bindings(110).is_empty());
    assert_eq!(bindings(120), [("y", 0), ("z", 0)]);
    assert_eq!(bindings(123), [("y", 2), ("z", 0)]);
    assert_eq!(bindings(125), [("y", 1), ("z", 1)]);
    assert_eq!(bindings(129), [("y", 0), ("z", 0)]);
    Ok(())
}
