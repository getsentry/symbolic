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
        variable_locations: 0,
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

    insta::assert_snapshot!(s, @"
    no variables  : 219.95 KiB
    with variables: 489.77 KiB
    variables     : 269.82 KiB (55.09%)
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
fn test_straddling_function_does_not_truncate_end_into_low_ranges() -> Result<(), Error> {
    use symbolic_common::{Language, Name, NameMangling};
    use symbolic_debuginfo::Function;

    let make_function = |name, address, size| Function {
        address,
        size,
        name: Name::new(name, NameMangling::Unmangled, Language::Rust),
        compilation_dir: b"",
        lines: vec![],
        inlinees: vec![],
        inline: false,
        variables: vec![],
    };

    let low = make_function("low", 0x10, 0x30);
    // Ends at 0x1_0000_0020; truncating to u32 would insert a sentinel at 0x20.
    let straddling = make_function("straddling", 0xffff_ff00, 0x120);

    for low_first in [true, false] {
        let mut converter = SymCacheConverter::new();
        if low_first {
            converter.process_symbolic_function(&low);
            converter.process_symbolic_function(&straddling);
        } else {
            converter.process_symbolic_function(&straddling);
            converter.process_symbolic_function(&low);
        }

        let mut symcache = Vec::new();
        converter.serialize(&mut Cursor::new(&mut symcache))?;
        let cache = SymCache::parse(&symcache)?;

        let names = |addr| {
            cache
                .lookup(addr)
                .map(|sl| sl.function().name().to_owned())
                .collect::<Vec<_>>()
        };

        assert_eq!(names(0x20), ["low"]);
        assert_eq!(names(0x3f), ["low"]);
        assert!(names(0x40).is_empty());
        assert_eq!(names(0xffff_ff00), ["straddling"]);
        assert_eq!(names(0xffff_ffff), ["straddling"]);
        assert!(names(0x1_0000_0000).is_empty());
    }

    // Also cover a function starting low with a huge size whose end wraps past u32::MAX
    // (0x11d255 + 0xffee9d55 == 0x1_0000_6faa).
    let mut converter = SymCacheConverter::new();
    converter.process_symbolic_function(&make_function("low", 0x6f00, 0x100));
    converter.process_symbolic_function(&make_function("large", 0x11_d255, 0xffee_9d55));

    let mut symcache = Vec::new();
    converter.serialize(&mut Cursor::new(&mut symcache))?;
    let cache = SymCache::parse(&symcache)?;

    let names = |addr| {
        cache
            .lookup(addr)
            .map(|sl| sl.function().name().to_owned())
            .collect::<Vec<_>>()
    };

    assert_eq!(names(0x6faa), ["low"]);
    assert!(names(0x7000).is_empty());
    assert_eq!(names(0x11_d255), ["large"]);
    assert_eq!(names(0xffff_ffff), ["large"]);
    assert!(names(0x1_0000_0000).is_empty());

    Ok(())
}

#[test]
fn test_function_ending_at_u32_ceiling_and_u64_max_size() -> Result<(), Error> {
    use symbolic_common::{Language, Name, NameMangling};
    use symbolic_debuginfo::Function;

    let make_function = |name, address, size| Function {
        address,
        size,
        name: Name::new(name, NameMangling::Unmangled, Language::Rust),
        compilation_dir: b"",
        lines: vec![],
        inlinees: vec![],
        inline: false,
        variables: vec![],
    };

    // Exact 32-bit ceiling: end_address() == 0x1_0000_0000 (truncates to 0x0).
    {
        let mut converter = SymCacheConverter::new();
        converter.process_symbolic_function(&make_function("at_ceiling", 0xffff_ff00, 0x100));

        let mut symcache = Vec::new();
        converter.serialize(&mut Cursor::new(&mut symcache))?;
        let cache = SymCache::parse(&symcache)?;

        assert!(cache.lookup(0x0).next().is_none());
        assert_eq!(
            cache.lookup(0xffff_ff00).next().unwrap().function().name(),
            "at_ceiling"
        );
        assert_eq!(
            cache.lookup(0xffff_ffff).next().unwrap().function().name(),
            "at_ceiling"
        );
        assert!(cache.lookup(0x1_0000_0000).next().is_none());
        assert!(format!("{cache:?}").contains("ranges: 1,"));
    }

    // Saturating size == u64::MAX: end_address() == u64::MAX (truncates to u32::MAX,
    // which would otherwise overwrite the last valid u32 address with a sentinel).
    {
        let mut converter = SymCacheConverter::new();
        converter.process_symbolic_function(&make_function("zero", 0x0, 0x20));
        converter.process_symbolic_function(&make_function("max_size", 0xffff_ff00, u64::MAX));

        let mut symcache = Vec::new();
        converter.serialize(&mut Cursor::new(&mut symcache))?;
        let cache = SymCache::parse(&symcache)?;

        assert_eq!(cache.lookup(0x0).next().unwrap().function().name(), "zero");
        assert!(cache.lookup(0x20).next().is_none());
        assert_eq!(
            cache.lookup(0xffff_ff00).next().unwrap().function().name(),
            "max_size"
        );
        assert_eq!(
            cache.lookup(0xffff_ffff).next().unwrap().function().name(),
            "max_size"
        );
        assert!(cache.lookup(0x1_0000_0000).next().is_none());
    }

    Ok(())
}

#[test]
fn test_straddling_inlinee_does_not_truncate_end_into_low_ranges() -> Result<(), Error> {
    use symbolic_common::{Language, Name, NameMangling};
    use symbolic_debuginfo::{FileInfo, Function, LineInfo};

    let mut converter = SymCacheConverter::new();
    converter.process_symbolic_function(&Function {
        address: 0x10,
        size: 0x40,
        name: Name::new("low", NameMangling::Unmangled, Language::Rust),
        compilation_dir: b"",
        lines: vec![],
        inlinees: vec![],
        inline: false,
        variables: vec![],
    });
    // Outer ends at 0x1_0000_0030 and inlinee ends at 0x1_0000_0020; neither must
    // insert a truncated sentinel inside `low` [0x10, 0x50).
    converter.process_symbolic_function(&Function {
        address: 0xffff_ff00,
        size: 0x130,
        name: Name::new("outer", NameMangling::Unmangled, Language::Rust),
        compilation_dir: b"",
        lines: vec![LineInfo {
            address: 0xffff_ff00,
            size: Some(0x130),
            file: FileInfo::from_filename(b"main.rs"),
            line: 10,
        }],
        inlinees: vec![Function {
            address: 0xffff_ff10,
            size: 0x110,
            name: Name::new("inlinee", NameMangling::Unmangled, Language::Rust),
            compilation_dir: b"",
            lines: vec![LineInfo {
                address: 0xffff_ff10,
                size: Some(0x110),
                file: FileInfo::from_filename(b"main.rs"),
                line: 20,
            }],
            inlinees: vec![],
            inline: true,
            variables: vec![],
        }],
        inline: false,
        variables: vec![],
    });

    let mut symcache = Vec::new();
    converter.serialize(&mut Cursor::new(&mut symcache))?;
    let cache = SymCache::parse(&symcache)?;

    let names = |addr| {
        cache
            .lookup(addr)
            .map(|sl| sl.function().name().to_owned())
            .collect::<Vec<_>>()
    };

    assert_eq!(names(0x20), ["low"]);
    assert_eq!(names(0x30), ["low"]);
    assert!(names(0x50).is_empty());
    assert_eq!(names(0xffff_ff05), ["outer"]);
    assert_eq!(names(0xffff_ff20), ["inlinee", "outer"]);
    assert_eq!(names(0xffff_ffff), ["inlinee", "outer"]);
    assert!(names(0x1_0000_0000).is_empty());

    Ok(())
}
