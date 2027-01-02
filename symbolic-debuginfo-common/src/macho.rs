//! Support for Mach Objects, used on macOS and iOS.

#[cfg(feature = "macho")]
mod metadata;
#[cfg(feature = "macho")]
pub use metadata::*;

/// Tests whether the buffer contains either a Mach Object or a Fat Mach Object.
/// Fat Mach-O files are accepted only when `archive` is set.
pub fn test(data: &[u8], archive: bool) -> bool {
    is_fat(data).is_some_and(|fat| !fat || archive)
}

/// Determines if the binary content is a macho object, and whether or not it is fat
pub fn is_fat(data: &[u8]) -> Option<bool> {
    match u32::from_be_bytes(*data.first_chunk()?) {
        0xcafe_babe => {
            // so this is kind of stupid but java class files share the same cutesy magic
            // as a macho fat file (CAFEBABE).  This means that we often claim that a java
            // class file is actually a macho binary but it's not.  The next 32 bits encode
            // the number of embedded architectures in a fat mach.  In case of a JAR file
            // we have 2 bytes for minor version and 2 bytes for major version of the class
            // file format.
            //
            // The internet suggests the first public version of Java had the class version
            // 45.  Thus the logic applied here is that if the number is >= 45 we're more
            // likely to have a java class file than a macho file with 45 architectures
            // which should be very rare.
            //
            // https://docs.oracle.com/javase/specs/jvms/se6/html/ClassFile.doc.html
            let count = u32::from_be_bytes(*data[4..].first_chunk()?);
            (count <= 44).then_some(true)
        }
        0xfeed_face | 0xcefa_edfe | 0xfeed_facf | 0xcffa_edfe => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileFormat, peek_archive, peek_object};

    #[test]
    fn test_fat_macho_and_java_class() {
        let mut header = [0; 16];
        header[..4].copy_from_slice(b"\xca\xfe\xba\xbe");
        assert_eq!(is_fat(&header[..7]), None);
        header[7] = 44;
        assert_eq!(peek_archive(&header), FileFormat::MachO);
        assert_eq!(peek_object(&header), FileFormat::Unknown);
        header[7] = 45;
        assert_eq!(peek_archive(&header), FileFormat::Unknown);
        assert_eq!(is_fat(&header), None);
    }
}
