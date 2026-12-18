//! Support for Breakpad ASCII symbols, used by the Breakpad and Crashpad libraries.

/// Tests whether the buffer could contain a Breakpad object.
pub fn test(data: &[u8]) -> bool {
    data.starts_with(b"MODULE ")
}
