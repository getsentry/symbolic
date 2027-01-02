//! Support for Portable Executables, an extension of COFF used on Windows.

/// Tests whether the buffer could contain an PE object.
pub fn test(data: &[u8]) -> bool {
    data.starts_with(b"MZ")
}
