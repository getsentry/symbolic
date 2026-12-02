#![cfg(feature = "wasm-sourcemap")]

use symbolic_common::DebugId;
use symbolic_debuginfo::wasm::WasmObject;
use symbolic_debuginfo::wasm_sourcemap::{WasmSourceMap, WasmSourceMapError, WasmSourceMapObject};
use symbolic_debuginfo::{DebugSession, FileFormat, ObjectLike};
use symbolic_testutils::fixture;

#[test]
fn test_missing_debug_id() {
    let data = br#"{"version":3,"sources":["a.c"],"names":[],"mappings":"gBAAA"}"#;
    let map = WasmSourceMap::parse(data).unwrap();
    assert_eq!(map.debug_id(), None);
}

#[test]
fn test_debug_id_matches_module() {
    let wasm_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm")).unwrap();
    let module = WasmObject::parse(&wasm_bytes).unwrap();
    let map_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm.map")).unwrap();
    let map = WasmSourceMap::parse(&map_bytes).unwrap();
    assert_eq!(map.debug_id(), Some(module.debug_id()));
}

#[test]
fn test_invalid_json() {
    let data = br#"{not json"#;
    let result = WasmSourceMap::parse(data);
    assert!(matches!(result, Err(WasmSourceMapError::Parse(_))));
}

#[test]
fn test_javascript_map() {
    let data = br#"{"version":3,"sources":["a.js"],"names":[],"mappings":"AAAA;AACA"}"#;
    let result = WasmSourceMap::parse(data);
    assert!(matches!(result, Err(WasmSourceMapError::NotWasm(1))));
}

#[test]
fn test_index_map() {
    let data = br#"{"version":3,"sections":[]}"#;
    let result = WasmSourceMap::parse(data);
    assert!(matches!(result, Err(WasmSourceMapError::UnsupportedFormat)));
}

#[test]
fn test_object_delegates_to_module() {
    let wasm_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm")).unwrap();
    let module = WasmObject::parse(&wasm_bytes).unwrap();
    let map_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm.map")).unwrap();
    let map = WasmSourceMap::parse(&map_bytes).unwrap();

    // Read what we compare against before `new` takes ownership of the module.
    let module_debug_id = module.debug_id();
    let module_code_id = module.code_id();
    let module_arch = module.arch();
    let module_symbol_count = module.symbols().count();

    let object = WasmSourceMapObject::new(module, map).unwrap();

    assert_eq!(object.debug_id(), module_debug_id);
    assert_eq!(object.code_id(), module_code_id);
    assert_eq!(object.arch(), module_arch);
    assert_eq!(object.symbols().count(), module_symbol_count);
    assert_eq!(object.file_format(), FileFormat::Wasm);
    assert!(object.has_debug_info());
}

#[test]
fn test_debug_id_mismatch() {
    let wasm_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm")).unwrap();
    let module = WasmObject::parse(&wasm_bytes).unwrap();
    let module_id = module.debug_id();

    let map_json = br#"{"version":3,"sources":["a.c"],"names":[],"mappings":"gBAAA","debugId":"00000000-0000-0000-0000-000000000001"}"#;
    let map = WasmSourceMap::parse(map_json).unwrap();

    let result = WasmSourceMapObject::new(module, map);

    let Err(WasmSourceMapError::DebugIdMismatch {
        module_id: got_module,
        map_id: got_map,
    }) = result
    else {
        panic!("expected a DebugIdMismatch error");
    };

    assert_eq!(got_module, module_id);
    assert_eq!(
        got_map,
        "00000000-0000-0000-0000-000000000001"
            .parse::<DebugId>()
            .unwrap()
    );
}

#[test]
fn test_session_functions() {
    let wasm_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm")).unwrap();
    let module = WasmObject::parse(&wasm_bytes).unwrap();
    let map_bytes = std::fs::read(fixture("wasm/sourcemap/app.wasm.map")).unwrap();
    let map = WasmSourceMap::parse(&map_bytes).unwrap();
    let object = WasmSourceMapObject::new(module, map).unwrap();
    let session = object.debug_session().unwrap();
    let functions: Vec<_> = session.functions().map(Result::unwrap).collect();
    assert_eq!(functions.len(), object.symbols().count());

    let function = functions
        .iter()
        .find(|f| f.address <= 0x1d2 && 0x1d2 < f.address + f.size)
        .expect("function containing 0x1d2");
    let line = function
        .lines
        .iter()
        .find(|l| l.address <= 0x1d2 && 0x1d2 < l.address + l.size.unwrap())
        .expect("line at 0x1d2 in function containing 0x1d2");
    assert_eq!(line.line, 6);
    assert_eq!(line.file.name_str(), "app.c");
}
