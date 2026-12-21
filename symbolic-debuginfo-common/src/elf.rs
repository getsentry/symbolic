//! Support for the Executable and Linkable Format, used on Linux.

#[cfg(feature = "elf")]
mod metadata;
#[cfg(feature = "elf")]
pub use metadata::*;

/// Tests whether the buffer could contain an ELF object.
pub fn test(data: &[u8]) -> bool {
    data.starts_with(b"\x7fELF")
}
