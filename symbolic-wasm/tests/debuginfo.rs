use symbolic_wasm::debuginfo::Archive;

mod common;

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_archive() {
    let data = common::fixture("symbolic-testutils/fixtures/linux/crash.debug");

    let archive = Archive::new(data).unwrap();

    assert_eq!(archive.file_format(), "elf");
    assert_eq!(archive.object_count(), 1);
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_archive_zstd() {
    let data = common::fixture("symbolic-testutils/fixtures/linux/crash.debug-zstd");

    let archive = Archive::new(data).unwrap();

    assert_eq!(archive.file_format(), "elf");
    assert_eq!(archive.object_count(), 1);
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_archive_zlib() {
    let data = common::fixture("symbolic-testutils/fixtures/linux/crash.debug-zlib");

    let archive = Archive::new(data).unwrap();

    assert_eq!(archive.file_format(), "elf");
    assert_eq!(archive.object_count(), 1);
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_archive_objects() {
    let data = common::fixture("symbolic-testutils/fixtures/linux/crash.debug");

    let archive = Archive::new(data).unwrap();
    let mut objects = archive.objects().unwrap();
    assert_eq!(objects.len(), 1);
    let object = objects.remove(0);

    assert_eq!(&object.debug_id(), "c0bcc3f1-9827-fe65-3058-404b2831d9e6");
    assert_eq!(
        object.code_id().as_deref(),
        Some("f1c3bcc0279865fe3058404b2831d9e64135386c")
    );
    assert_eq!(&object.arch(), "x86_64");
    assert_eq!(&object.file_format(), "elf");
    assert_eq!(&object.kind(), "dbg");
    assert!(object.has_debug_info());
    assert!(!object.has_unwind_info());
    assert!(object.has_symbols());
    assert!(!object.has_sources());
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_object_data_single_object() {
    // A single-object archive's object spans the whole file.
    let data = common::fixture("symbolic-testutils/fixtures/linux/crash.debug");

    let archive = Archive::new(data.clone()).unwrap();
    let object = archive.objects().unwrap().remove(0);

    assert_eq!(object.data(), data);
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_object_data_fat_macho() {
    // Each slice of a fat Mach-O is a standalone, single-object file.
    let data = common::fixture(
        "symbolic-testutils/fixtures/macos/Example.framework.dSYM/Contents/Resources/DWARF/Example",
    );

    let archive = Archive::new(data.clone()).unwrap();
    let objects = archive.objects().unwrap();
    assert!(objects.len() > 1);

    for object in objects {
        let slice = object.data();
        assert!(slice.len() < data.len());

        let slice_archive = Archive::new(slice).unwrap();
        assert_eq!(slice_archive.file_format(), "macho");
        let mut slice_objects = slice_archive.objects().unwrap();
        assert_eq!(slice_objects.len(), 1);
        let slice_object = slice_objects.remove(0);
        assert_eq!(slice_object.debug_id(), object.debug_id());
        assert_eq!(slice_object.arch(), object.arch());
    }
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_embedded_ppdb_none() {
    // A managed PE that does NOT embed a Portable PDB.
    let data =
        common::fixture("symbolic-testutils/fixtures/windows/Sentry.Samples.Console.Basic.dll");

    let archive = Archive::new(data).unwrap();
    let mut objects = archive.objects().unwrap();
    let object = objects.remove(0);

    assert_eq!(&object.file_format(), "pe");
    let pe = object.as_pe().unwrap();
    assert!(pe.embedded_ppdb().unwrap().is_none());
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_embedded_ppdb_some() {
    // A managed PE that embeds a deflate-compressed Portable PDB.
    let data = common::fixture(
        "symbolic-testutils/fixtures/windows/Sentry.Samples.Console.Basic-embedded-ppdb.dll",
    );

    let archive = Archive::new(data).unwrap();
    let mut objects = archive.objects().unwrap();
    let object = objects.remove(0);

    let pe = object.as_pe().unwrap();
    let ppdb = pe.embedded_ppdb().unwrap().unwrap();

    // Decompressed size matches what symbolic-debuginfo reports for this fixture,
    // and the bytes carry the Portable PDB metadata version string.
    assert_eq!(ppdb.len(), 10540);
    assert_eq!(&ppdb[15..25], b"\0PDB v1.0\0");

    // The extracted bytes are a standalone Portable PDB that parses on its own.
    let ppdb_archive = Archive::new(ppdb).unwrap();
    assert_eq!(ppdb_archive.file_format(), "portablepdb");
    assert_eq!(ppdb_archive.object_count(), 1);
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_as_pe_none_for_non_pe() {
    // Non-PE objects cannot be narrowed to a PE, so `as_pe` yields `None`.
    let data = common::fixture("symbolic-testutils/fixtures/linux/crash.debug");

    let archive = Archive::new(data).unwrap();
    let mut objects = archive.objects().unwrap();
    let object = objects.remove(0);

    assert_eq!(&object.file_format(), "elf");
    assert!(object.as_pe().is_none());
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_debug_session_files() {
    let data =
        common::fixture("symbolic-testutils/fixtures/windows/Sentry.Samples.Console.Basic.pdb");

    let archive = Archive::new(data).unwrap();
    let mut objects = archive.objects().unwrap();
    let object = objects.remove(0);

    let session = object.debug_session().unwrap();
    let files = session.files().unwrap();

    assert!(!files.is_empty());
    assert!(files.iter().all(|file| !file.abs_path_str().is_empty()));
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_debug_session_source_by_path() {
    let data =
        common::fixture("symbolic-testutils/fixtures/windows/Sentry.Samples.Console.Basic.pdb");

    let archive = Archive::new(data).unwrap();
    let mut objects = archive.objects().unwrap();
    let object = objects.remove(0);

    let session = object.debug_session().unwrap();
    let first = session.files().unwrap().remove(0).abs_path_str();

    // A referenced path resolves without error (contents may or may not be embedded).
    session.source_by_path(&first).unwrap();

    // A path the object does not reference resolves to nothing.
    assert!(
        session
            .source_by_path("/definitely/not/a/referenced/source")
            .unwrap()
            .is_none()
    );
}

#[test]
#[wasm_bindgen_test::wasm_bindgen_test]
fn test_source_bundle_writer_add_file() {
    use symbolic_wasm::debuginfo::sourcebundle::SourceBundleWriter;

    let mut writer = SourceBundleWriter::new().unwrap();
    writer.set_attribute(
        "debug_id".into(),
        "3249d99d-0c40-4931-8610-f4e4fb0b6936-1".into(),
    );
    writer.set_attribute("object_name".into(), "main.pdb".into());
    writer.set_attribute("arch".into(), "x86_64".into());

    assert!(
        writer
            .add_file(r"C:\src\main.cpp", b"int main() {}\n")
            .unwrap()
    );
    // Not valid UTF-8, so it is skipped rather than failing the bundle.
    assert!(!writer.add_file(r"C:\src\data.bin", &[0xff, 0xfe]).unwrap());
    assert!(!writer.is_empty());

    let bundle = writer.finish().unwrap();
    let archive = Archive::new(bundle).unwrap();
    assert_eq!(archive.file_format(), "sourcebundle");

    let objects = archive.objects().unwrap();
    assert_eq!(objects.len(), 1);
    assert_eq!(
        objects[0].debug_id(),
        "3249d99d-0c40-4931-8610-f4e4fb0b6936-1"
    );

    let session = objects[0].debug_session().unwrap();
    let source = session.source_by_path(r"C:\src\main.cpp").unwrap().unwrap();
    assert_eq!(source.contents.as_deref(), Some("int main() {}\n"));
    assert!(
        session
            .source_by_path(r"C:\src\data.bin")
            .unwrap()
            .is_none()
    );
}

#[cfg(target_arch = "wasm32")]
mod wasm_only {
    use super::*;

    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use symbolic_wasm::debuginfo::sourcebundle::SourceBundleWriter;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn test_source_bundle_writer_write_object() {
        let object = {
            let data = common::fixture(
                "symbolic-testutils/fixtures/windows/Sentry.Samples.Console.Basic.pdb",
            );
            let archive = Archive::new(data).unwrap();
            let mut objects = archive.objects().unwrap();
            objects.remove(0)
        };

        let filter_call_count = Rc::new(AtomicUsize::new(0));
        let filter = {
            let filter_call_count = Rc::clone(&filter_call_count);
            Closure::<dyn Fn(JsValue, JsValue) -> bool>::new(move |_, _| -> bool {
                filter_call_count.fetch_add(1, Ordering::Relaxed);
                true
            })
            .into_js_value()
        };

        let provider = Closure::<dyn Fn(String) -> js_sys::Uint8Array>::new(move |path| {
            let source = format!("// synthetic source for {path}\n");
            js_sys::Uint8Array::new_from_slice(source.as_bytes())
        })
        .into_js_value();

        let writer = SourceBundleWriter::new().unwrap();
        let bundle = writer
            .write_object(
                &object,
                "whatever",
                &filter.unchecked_into(),
                &provider.unchecked_into(),
            )
            .unwrap()
            .unwrap();

        assert_eq!(filter_call_count.load(Ordering::Relaxed), 4);

        let bundle_archive = Archive::new(bundle).unwrap();
        assert_eq!(bundle_archive.file_format(), "sourcebundle");

        let bundle_objects = bundle_archive.objects().unwrap();
        assert_eq!(bundle_objects.len(), 1);
        assert!(bundle_objects[0].has_sources());
    }
}
