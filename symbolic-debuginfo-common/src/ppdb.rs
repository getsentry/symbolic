//! Support for Portable PDB Objects.

/// Signature for physical metadata as specified by ECMA-335.
pub const METADATA_SIGNATURE: u32 = u32::from_le_bytes(*b"BSJB");

/// Checks whether the provided buffer could potentially be a Portable PDB file,
/// without fully parsing it.
pub fn test(data: &[u8]) -> bool {
    // The parser borrows the 16-byte ECMA-335 header directly as a C struct.
    data.len() >= 16
        && data.as_ptr().cast::<u32>().is_aligned()
        && data.starts_with(&METADATA_SIGNATURE.to_ne_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileFormat, peek_archive, peek_object};

    #[test]
    fn portable_pdb() {
        #[repr(align(4))]
        struct Header([u8; 17]);
        let mut header = Header([0; 17]);
        header.0[..4].copy_from_slice(b"BSJB");
        assert_eq!(peek_object(&header.0[..16]), FileFormat::PortablePdb);
        assert_eq!(peek_archive(&header.0[..16]), FileFormat::PortablePdb);
        assert!(!test(&header.0[..15]));
        header.0.copy_within(0..4, 1);
        assert!(!test(&header.0[1..]));
    }
}
