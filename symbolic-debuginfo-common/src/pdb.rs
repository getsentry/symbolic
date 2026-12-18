//! Support for Program Database, the debug companion format on Windows.

#[cfg(feature = "pdb")]
mod metadata;
#[cfg(feature = "pdb")]
pub use metadata::*;

/// Tests whether the buffer could contain a PDB object.
pub fn test(data: &[u8]) -> bool {
    // NB: "Microsoft C/C++ program database 2.00" is not supported by the pdb crate, so there
    // is no point in pretending we could read it.
    data.starts_with(b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0")
}
