use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

use similar_asserts::assert_eq;
use symbolic_common::ByteView;
use symbolic_debuginfo::Object;
use symbolic_probe::{ObjectInfo, probe};
use symbolic_testutils::fixture;

/// A reader that counts the bytes read through it.
#[derive(Debug)]
struct CountingReader<R> {
    inner: R,
    read: u64,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn test_pdb_matches_symbolic_debuginfo() {
    for name in [
        "windows/crash.pdb",
        "windows/crash_with_srcsrv.pdb",
        "windows/CrashWithException.pdb",
    ] {
        let view = ByteView::open(fixture(name)).unwrap();
        let object = Object::parse(&view).unwrap();
        let expected = ObjectInfo {
            file_format: "pdb",
            kind: "dbg",
            arch: object.arch(),
            debug_id: object.debug_id(),
            code_id: object.code_id(),
            has_symbols: object.has_symbols(),
            has_debug_info: object.has_debug_info(),
            has_unwind_info: object.has_unwind_info(),
            has_sources: object.has_sources(),
        };
        assert_eq!(object.file_format().to_string(), expected.file_format);
        assert_eq!(object.kind().to_string(), expected.kind);

        let mut reader = CountingReader {
            inner: File::open(fixture(name)).unwrap(),
            read: 0,
        };
        let info = probe(&mut reader).unwrap();

        assert_eq!(info, Some(expected), "{name}");
        assert!(
            reader.read < view.len() as u64 / 4,
            "{name}: read {} of {} bytes",
            reader.read,
            view.len()
        );
    }
}

#[test]
fn test_unsupported_format() {
    for name in ["linux/crash.debug", "windows/portable.pdb"] {
        let file = File::open(fixture(name)).unwrap();
        assert_eq!(probe(file).unwrap(), None, "{name}");
    }
}

#[test]
fn test_file_shorter_than_magic() {
    assert_eq!(probe(io::Cursor::new(b"MZ")).unwrap(), None);
}
