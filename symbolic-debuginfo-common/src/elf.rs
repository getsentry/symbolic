//! Support for the Executable and Linkable Format, used on Linux.

/// Tests whether the buffer could contain an ELF object.
pub fn test(data: &[u8]) -> bool {
    data.starts_with(b"\x7fELF")
}
