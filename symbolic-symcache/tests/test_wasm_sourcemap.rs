use std::io::Cursor;

use symbolic_debuginfo::wasm::WasmObject;
use symbolic_debuginfo::wasm_sourcemap::{WasmSourceMapObject, sourcemap};
use symbolic_symcache::{SymCache, SymCacheConverter};
use symbolic_testutils::fixture;

// The lookup tests below use the fixture's `compute` function, whose body is `0x1a0..0x22a`.
// `divide` is inlined into it. A source map entry covers every address up to the next entry:
//
//   address  0x1a0  0x1a3      0x1aa  0x1ac          0x1d2     0x1d3 0x227      0x22a  0x22c
//            ┌──────┬──────────┬──────┬──────────────┬─────────┬─────┬──────────┬──────┬─────
//   map      │ none │ app.c:12 │ none │ app.c:12 ··· │ app.c:6 │ ··· │ app.c:15 │ none │
//   function │◀────────────────── compute, body 0x1a0..0x22a ──────────────────▶│ size │ main
//   test       ▲                           ▲          ▲                            ▲
//            0x1a1                       0x1b0      0x1d2                        0x22b
//
// The same entries, with the instruction at each address:
//
//   address  instruction             map entry
//   0x1a1    locals declaration      (none yet)    -> 0x1a1: function, but no file or line
//   0x1a3    local.get 0             app.c:12      for (int i = 0; i < x; i++) {
//   0x1aa    i32.const 0             (no source)   compiler-generated early `return 0`
//   0x1ae    local.get 0             app.c:12      -> 0x1b0: line 12
//   0x1d2    i32.div_u               app.c:6       -> 0x1d2: line 6, `a / b` of the inlined divide
//   0x227    local.get 2             app.c:15      return total;
//   0x22a    (main's size prefix)    (no source)   end-of-function marker, outside every body
//                                                  -> 0x22b: nothing, it is not inside any function
//
// The map records the file as `../app.c`, because emcc ran in a subdirectory. The fixture README
// explains how to regenerate this view.
fn build_symcache_bytes() -> Vec<u8> {
    let wasm_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm")).unwrap();
    let module = WasmObject::parse(&wasm_bytes).unwrap();
    let map_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm.map")).unwrap();
    let map = sourcemap::SourceMap::from_slice(&map_bytes).unwrap();

    let wasm_object = WasmSourceMapObject::new(module, map).unwrap();

    let mut buffer = Vec::new();
    let mut converter = SymCacheConverter::new();
    converter.process_object(&wasm_object).unwrap();
    converter.serialize(&mut Cursor::new(&mut buffer)).unwrap();
    buffer
}

#[test]
fn test_symcache_lookup_line_in_divide() {
    let buffer = build_symcache_bytes();
    let symcache = SymCache::parse(&buffer).unwrap();

    let result: Vec<_> = symcache.lookup(0x1d2).collect();
    assert_eq!(result[0].file().unwrap().full_path(), "../app.c");
    assert_eq!(result[0].line(), 6);
}

#[test]
fn test_symcache_another_line() {
    let buffer = build_symcache_bytes();
    let symcache = SymCache::parse(&buffer).unwrap();

    let result: Vec<_> = symcache.lookup(0x1b0).collect();
    assert_eq!(result[0].file().unwrap().full_path(), "../app.c");
    assert_eq!(result[0].line(), 12);
}

#[test]
fn test_symcache_function_only() {
    let buffer = build_symcache_bytes();
    let symcache = SymCache::parse(&buffer).unwrap();

    let result: Vec<_> = symcache.lookup(0x1a1).collect();
    assert!(!result.is_empty());
    assert!(result[0].file().is_none());
    assert_eq!(result[0].line(), 0);
}

#[test]
fn test_symcache_between_functions() {
    let buffer = build_symcache_bytes();
    let symcache = SymCache::parse(&buffer).unwrap();

    let result: Vec<_> = symcache.lookup(0x22b).collect();
    assert!(result.is_empty())
}

#[test]
fn test_symcache_no_source() {
    let buffer = build_symcache_bytes();
    let symcache = SymCache::parse(&buffer).unwrap();

    let result: Vec<_> = symcache.lookup(0x1aa).collect();
    assert!(!result.is_empty());
    assert_eq!(result[0].file().unwrap().full_path(), "");
    assert_eq!(result[0].line(), 0);
}

/// A map whose entries are out of address order and repeat an address, against the fixture's
/// `compute` body (`0x1a0..0x22a`). In map order:
///
///   0x1c0 -> a.c:30, then 0x1b0 -> a.c:20, then 0x1c0 again -> a.c:40
///
/// Entries are sorted by address, and when two share an address, the last one in map order wins.
#[test]
fn test_symcache_unsorted_and_duplicate_entries() {
    let wasm_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm")).unwrap();
    let module = WasmObject::parse(&wasm_bytes).unwrap();
    let map = sourcemap::SourceMap::from_slice(
        br#"{"version":3,"sources":["a.c"],"names":[],"mappings":"gcA6BA,hBAVA,gBAoBA"}"#,
    )
    .unwrap();
    let wasm_object = WasmSourceMapObject::new(module, map).unwrap();

    let mut buffer = Vec::new();
    let mut converter = SymCacheConverter::new();
    converter.process_object(&wasm_object).unwrap();
    converter.serialize(&mut Cursor::new(&mut buffer)).unwrap();
    let symcache = SymCache::parse(&buffer).unwrap();

    let line_at = |addr| symcache.lookup(addr).next().map(|l| l.line());
    assert_eq!(line_at(0x1b0), Some(20));
    assert_eq!(line_at(0x1bf), Some(20));
    assert_eq!(line_at(0x1c0), Some(40));
}
