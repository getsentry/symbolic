//! Support for Source Bundles, a proprietary archive containing source code.

/// Magic bytes of a source bundle. They are prepended to the ZIP file.
pub const SOURCE_BUNDLE_MAGIC: [u8; 4] = *b"SYSB";

/// Tests whether the buffer could contain a `SourceBundle`.
pub fn test(data: &[u8]) -> bool {
    data.starts_with(&SOURCE_BUNDLE_MAGIC)
}
