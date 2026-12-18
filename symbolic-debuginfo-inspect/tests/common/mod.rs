use std::fs;

use symbolic_debuginfo_inspect::{Archive, Object, ObjectDescriptor};
use symbolic_testutils::fixture;

fn member_bytes<'a>(bytes: &'a [u8], member: &ObjectDescriptor) -> Option<&'a [u8]> {
    assert!(member.compression().is_none());
    let data = bytes.get(usize::try_from(member.offset()).ok()?..)?;
    match member.size() {
        Some(size) => data.get(..usize::try_from(size).ok()?),
        None => Some(data),
    }
}

pub fn compare_full_parser(path: &str) {
    let bytes = fs::read(fixture(path)).unwrap();

    let archive = Archive::parse(bytes.as_slice()).unwrap();
    let full = symbolic_debuginfo::Archive::parse(&bytes).unwrap();

    assert_eq!(archive.file_format(), full.file_format());
    assert_eq!(archive.object_count(), full.object_count());

    for (member, expected) in archive.objects().zip(full.objects()) {
        let member = member.unwrap();

        let expected = expected.unwrap();
        assert_eq!(member.file_format(), expected.file_format());

        let data = member_bytes(&bytes, &member).unwrap();
        assert_eq!(data, expected.data());

        let object = Object::parse(data).unwrap();
        assert_eq!(object.file_format(), expected.file_format());
        assert_eq!(object.arch().unwrap(), expected.arch());
        assert_eq!(object.kind().unwrap(), expected.kind());
        assert_eq!(object.debug_id().unwrap(), expected.debug_id());
        assert_eq!(object.code_id().unwrap(), expected.code_id());
        assert_eq!(object.has_symbols().unwrap(), expected.has_symbols());
        assert_eq!(object.has_debug_info().unwrap(), expected.has_debug_info());
        assert_eq!(
            object.has_unwind_info().unwrap(),
            expected.has_unwind_info()
        );
        assert_eq!(object.has_sources().unwrap(), expected.has_sources());
    }
}

macro_rules! test_compare_full_parser {
    ($name:ident, $path:expr $(,)?) => {
        #[test]
        fn $name() {
            $crate::common::compare_full_parser($path);
        }
    };
}

pub(crate) use test_compare_full_parser;
