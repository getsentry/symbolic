use crate::{FileFormat, breakpad, elf, macho, pdb, pe, ppdb, sourcebundle, wasm};

/// Tries to infer the object archive type from the start of the given buffer.
pub fn peek_archive(data: &[u8]) -> FileFormat {
    peek(data, true)
}

/// Tries to infer the object type from the start of the given buffer.
pub fn peek_object(data: &[u8]) -> FileFormat {
    peek(data, false)
}

/// Tries to infer the object type from the start of the given buffer.
///
/// If `archive` is set to `true`, multi architecture objects will be allowed. Otherwise, only
/// single-arch objects are checked.
fn peek(data: &[u8], archive: bool) -> FileFormat {
    if data.len() < 16 {
        return FileFormat::Unknown;
    }

    if elf::test(data) {
        return FileFormat::Elf;
    }
    if pe::test(data) {
        return FileFormat::Pe;
    }
    if pdb::test(data) {
        return FileFormat::Pdb;
    }
    if sourcebundle::test(data) {
        return FileFormat::SourceBundle;
    }
    if breakpad::test(data) {
        return FileFormat::Breakpad;
    }
    if wasm::test(data) {
        return FileFormat::Wasm;
    }
    if ppdb::test(data) {
        return FileFormat::PortablePdb;
    }
    if macho::test(data, archive) {
        return FileFormat::MachO;
    }
    FileFormat::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_objects() {
        for (prefix, format) in [
            (&b"\x7fELF"[..], FileFormat::Elf),
            (b"MZ", FileFormat::Pe),
            (b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0", FileFormat::Pdb),
            (b"SYSB", FileFormat::SourceBundle),
            (b"MODULE ", FileFormat::Breakpad),
            (b"\0asm", FileFormat::Wasm),
            (b"\xfe\xed\xfa\xce", FileFormat::MachO),
            (b"\xce\xfa\xed\xfe", FileFormat::MachO),
            (b"\xfe\xed\xfa\xcf", FileFormat::MachO),
            (b"\xcf\xfa\xed\xfe", FileFormat::MachO),
        ] {
            let mut data = [0; 32];
            data[..prefix.len()].copy_from_slice(prefix);
            assert_eq!(peek_object(&data), format);
            assert_eq!(peek_archive(&data), format);
            assert_eq!(peek_object(&data[..15]), FileFormat::Unknown);
            assert_eq!(peek_archive(&data[..15]), FileFormat::Unknown);
        }
    }
}
