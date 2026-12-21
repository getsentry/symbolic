use goblin::container::Ctx;
use goblin::elf::{self, Header, ProgramHeader, SectionHeader, note::Note};
use goblin::strtab::Strtab;
use symbolic_common::{Arch, CodeId, DebugId, Uuid};

use crate::ObjectKind;

const UUID_SIZE: usize = 16;
const SHF_COMPRESSED: u64 = elf::section_header::SHF_COMPRESSED as u64;

/// Maximum number of bytes hashed when there is no build ID.
pub const PAGE_SIZE: usize = 4096;

/// This file follows the first MIPS 32 bit ABI
#[allow(unused)]
const EF_MIPS_ABI_O32: u32 = 0x0000_1000;
/// O32 ABI extended for 64-bit architecture.
const EF_MIPS_ABI_O64: u32 = 0x0000_2000;
/// EABI in 32 bit mode.
#[allow(unused)]
const EF_MIPS_ABI_EABI32: u32 = 0x0000_3000;
/// EABI in 64 bit mode.
const EF_MIPS_ABI_EABI64: u32 = 0x0000_4000;

/// Any flag value that might indicate 64-bit MIPS.
const MIPS_64_FLAGS: u32 = EF_MIPS_ABI_O64 | EF_MIPS_ABI_EABI64;

/// The CPU architecture of this object, as specified in the ELF header.
pub fn arch(header: &Header) -> Arch {
    match header.e_machine {
        goblin::elf::header::EM_386 => Arch::X86,
        goblin::elf::header::EM_X86_64 => Arch::Amd64,
        goblin::elf::header::EM_AARCH64 => Arch::Arm64,
        // NOTE: This could actually be any of the other 32bit ARMs. Since we don't need this
        // information, we use the generic Arch::Arm. By reading CPU_arch and FP_arch attributes
        // from the SHT_ARM_ATTRIBUTES section it would be possible to distinguish the ARM arch
        // version and infer hard/soft FP.
        //
        // For more information, see:
        // http://code.metager.de/source/xref/gnu/src/binutils/readelf.c#11282
        // https://stackoverflow.com/a/20556156/4228225
        goblin::elf::header::EM_ARM => Arch::Arm,
        goblin::elf::header::EM_PPC => Arch::Ppc,
        goblin::elf::header::EM_PPC64 => Arch::Ppc64,
        goblin::elf::header::EM_MIPS | goblin::elf::header::EM_MIPS_RS3_LE => {
            if header.e_flags & MIPS_64_FLAGS != 0 {
                Arch::Mips64
            } else {
                Arch::Mips
            }
        }
        _ => Arch::Unknown,
    }
}

/// The kind of this object, as specified in the ELF header.
pub fn kind(header: &Header, has_interpreter: bool, has_text: impl FnOnce() -> bool) -> ObjectKind {
    const ET_SCE_DYNEXEC: u16 = 0xfe10;
    const ET_SCE_DYNAMIC: u16 = 0xfe18;

    let kind = match header.e_type {
        goblin::elf::header::ET_NONE => ObjectKind::None,
        goblin::elf::header::ET_REL => ObjectKind::Relocatable,
        goblin::elf::header::ET_EXEC => ObjectKind::Executable,
        goblin::elf::header::ET_DYN => ObjectKind::Library,
        goblin::elf::header::ET_CORE => ObjectKind::Dump,
        ET_SCE_DYNEXEC => ObjectKind::Executable,
        ET_SCE_DYNAMIC => ObjectKind::Library,
        _ => ObjectKind::Other,
    };

    // When stripping debug information into a separate file with objcopy,
    // the eh_type field still reads ET_EXEC. However, the interpreter is
    // removed. Since an executable without interpreter does not make any
    // sense, we assume ``Debug`` in this case.
    if kind == ObjectKind::Executable && !has_interpreter {
        return ObjectKind::Debug;
    }

    // The same happens for libraries. However, here we can only check for
    // a missing text section. If this still yields too many false positivies,
    // we will have to check either the size or offset of that section in
    // the future.
    if kind == ObjectKind::Library && !has_text() {
        return ObjectKind::Debug;
    }

    kind
}

/// Returns the code identifier for a nonempty ELF build ID.
pub fn code_id(build_id: Option<&[u8]>) -> Option<CodeId> {
    build_id
        .filter(|slice| !slice.is_empty())
        .map(CodeId::from_binary)
}

/// Converts an ELF object identifier into a `DebugId`.
///
/// The identifier data is first truncated or extended to match 16 byte size of
/// Uuids. If the data is declared in little endian, the first three Uuid fields
/// are flipped to match the big endian expected by the breakpad processor.
///
/// The `DebugId::appendix` field is always `0` for ELF.
pub fn debug_id(identifier: &[u8], ctx: Ctx) -> DebugId {
    let mut data = [0; UUID_SIZE];
    for (dst, src) in data.iter_mut().zip(identifier) {
        *dst = *src;
    }

    // Convert the first three UUID fields to the byte order expected by Breakpad.
    let uuid = if ctx.le.is_little() {
        Uuid::from_bytes_le(data)
    } else {
        Uuid::from_bytes(data)
    };
    DebugId::from_uuid(uuid)
}

/// Fall back to hashing the first page of the ".text" (program code) section.
/// This algorithm XORs 16-byte chunks directly into a UUID buffer.
pub fn debug_id_from_text(text: &[u8], ctx: Ctx) -> DebugId {
    let mut hash = [0; UUID_SIZE];
    for (i, byte) in text.iter().take(PAGE_SIZE).enumerate() {
        hash[i % UUID_SIZE] ^= byte;
    }
    debug_id(&hash, ctx)
}

/// Searches notes up to the first parse error for a GNU build ID.
pub fn build_id<'a>(
    notes: impl Iterator<Item = goblin::error::Result<Note<'a>>>,
) -> Option<&'a [u8]> {
    notes
        .map_while(Result::ok)
        .find(|note| note.n_type == elf::note::NT_GNU_BUILD_ID)
        .map(|note| note.desc)
}

/// Checks for a named GNU build ID section.
pub fn is_build_id_section(header: &SectionHeader, strings: &LazyStrtab<'_>) -> bool {
    header.sh_type == elf::section_header::SHT_NOTE
        && strings.get(header.sh_name) == Some(".note.gnu.build-id")
}

/// Length of a Sony build ID.
pub const SCE_BUILD_ID_SIZE: usize = 20;

/// Finds the fallback identifier in the Sony dynamic library segment.
pub fn sce_build_id_offset(headers: &[ProgramHeader]) -> Option<u64> {
    const PT_SCE_DYNLIBDATA: u32 = 0x61000000;
    headers
        .iter()
        .find(|ph| ph.p_type == PT_SCE_DYNLIBDATA && ph.p_filesz >= SCE_BUILD_ID_SIZE as u64)
        .map(|ph| ph.p_offset)
}

/// Tests a frame section using at most its first five bytes.
pub fn has_unwind_info(compressed: bool, data: &[u8]) -> bool {
    // Both the `eh_frame` and `debug_frame` sections contain a list of CIE and FDE entries.
    // The `eh_frame` spec mentions an explicit terminator CIE entry with length 0
    // (https://refspecs.linuxfoundation.org/LSB_3.0.0/LSB-PDA/LSB-PDA/ehframechpt.html).
    //
    // Checking for presence of the section is not a strong enough indicator to determine whether
    // this object contains unwind info, as the section may be empty and only contain the
    // terminator entry.
    //
    // The section must at least contain the length (4 bytes) and the length must not be zero
    // -> at least 5 bytes. Additionally check explicitly for the zero length terminator
    // to deal with potential trailing bytes.
    //
    // The DWARF spec for the `debug_frame` does not explicitly mention such a terminator,
    // but we can apply the same heuristic safely.
    //
    // See also: <https://github.com/getsentry/symbolicator/issues/2025>

    // Let's assume a section only containing a termination marker would never be compressed
    // and use the presence of the section as an indicator for unwind symbols.
    compressed || (data.len() > 4 && !data.starts_with(&[0, 0, 0, 0]))
}

/// Locates a section by its unprefixed name and reports whether it is compressed.
pub fn find_section<'a>(
    headers: &'a [SectionHeader],
    strings: &LazyStrtab<'_>,
    name: &str,
) -> Option<(bool, &'a SectionHeader)> {
    for header in headers {
        // The section type is usually SHT_PROGBITS, but some compilers also use
        // SHT_X86_64_UNWIND and SHT_MIPS_DWARF. We apply the same approach as elfutils,
        // matching against SHT_NOBITS, instead.
        if header.sh_type == elf::section_header::SHT_NOBITS {
            continue;
        }

        if let Some(section_name) = strings.get(header.sh_name) {
            if header.sh_offset == 0 {
                // We're defensive here. On darwin, dsymutil leaves phantom section headers
                // while stripping their data from the file by setting their offset to 0. We
                // know that no section can start at an absolute file offset of zero, so we can
                // safely skip them in case similar things happen on linux.
                continue;
            }

            if section_name.is_empty() {
                continue;
            }

            // Before SHF_COMPRESSED was a thing, compressed sections were prefixed with `.z`.
            // Support this as an override to the flag.
            let (compressed, section_name) = match section_name.strip_prefix(".z") {
                Some(name) => (true, name),
                None => match section_name.strip_prefix('.') {
                    Some(name) => (header.sh_flags & SHF_COMPRESSED != 0, name),
                    // We expect any section we look for to actually start with a `.`.
                    None => continue,
                },
            };

            if section_name != name {
                continue;
            }

            return Some((compressed, header));
        }
    }
    None
}

/// Similar to [`Strtab`] but is lazily parsed.
#[derive(Default)]
pub struct LazyStrtab<'a>(Strtab<'a>);

impl<'a> LazyStrtab<'a> {
    /// Uses an isolated, NUL-delimited section name table.
    pub fn from_bytes(bytes: &'a [u8]) -> Self {
        Self(Strtab::new(bytes, 0))
    }

    /// Creates a string table over `data[offset..offset + len]` without pre-parsing it.
    ///
    /// `Strtab::parse` allocates an index entry per string up front. Section headers can point several
    /// string tables at the same bytes, so pre-parsing lets a small file allocate many times its size.
    pub fn new(
        data: &'a [u8],
        offset: usize,
        len: usize,
        delim: u8,
    ) -> goblin::error::Result<Self> {
        offset
            .checked_add(len)
            .and_then(|end| data.get(offset..end))
            .map(|bytes| Strtab::new(bytes, delim))
            .ok_or_else(|| goblin::error::Error::Malformed("string table out of bounds".into()))
            .map(Self)
    }

    /// Looks up the string at `offset` in the string table.
    pub fn get(&self, offset: usize) -> Option<&'a str> {
        #[expect(
            deprecated,
            reason = "`Strtab::get_at` only works on pre-parsed tables, and `get_unsafe` panics on invalid UTF-8."
        )]
        self.0.get(offset)?.ok()
    }
}
