//! Support for the Executable and Linkable Format, used on Linux.

use std::borrow::Cow;
use std::error::Error;
use std::ffi::CStr;
use std::fmt;
use std::io::Read;

use flate2::bufread::ZlibDecoder;
use goblin::elf::compression_header::{CompressionHeader, ELFCOMPRESS_ZLIB};
use goblin::elf::{self, SectionHeader};
use goblin::elf64::sym::SymIterator;
use thiserror::Error;

use symbolic_common::{Arch, AsSelf, CodeId, DebugId, Uuid};

use crate::ParseObjectOptions;
use crate::base::*;
use crate::dwarf::{Dwarf, DwarfDebugSession, DwarfError, DwarfSection, Endian};

use self::parse::{Elf, LazyStrtab};

mod parse;

const UUID_SIZE: usize = 16;
const PAGE_SIZE: usize = 4096;

const SHN_UNDEF: usize = elf::section_header::SHN_UNDEF as usize;
const SHF_COMPRESSED: u64 = elf::section_header::SHF_COMPRESSED as u64;

/// The ELF compression header type for `zstd`, as that is not (yet) exported by `goblin`.
pub const ELFCOMPRESS_ZSTD: u32 = 2;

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

/// An error when dealing with [`ElfObject`].
#[derive(Debug, Error)]
#[error("invalid ELF file")]
pub struct ElfError {
    #[source]
    source: Option<Box<dyn Error + Send + Sync + 'static>>,
}

impl ElfError {
    /// Creates a new ELF error from an arbitrary error payload.
    fn new<E>(source: E) -> Self
    where
        E: Into<Box<dyn Error + Send + Sync>>,
    {
        let source = Some(source.into());
        Self { source }
    }
}

/// Executable and Linkable Format, used for executables and libraries on Linux.
pub struct ElfObject<'data> {
    elf: Elf<'data>,
    data: &'data [u8],
    is_malformed: bool,
    max_decompressed_section_size: Option<usize>,
}

impl<'data> ElfObject<'data> {
    /// Tests whether the buffer could contain an ELF object.
    pub fn test(data: &[u8]) -> bool {
        symbolic_debuginfo_common::elf::test(data)
    }

    /// Tries to parse an ELF object from the given slice.
    ///
    /// Will return a partially parsed ELF object
    /// if at least the program and section headers can be parsed.
    pub fn parse_with_opts(data: &'data [u8], opts: ParseObjectOptions) -> Result<Self, ElfError> {
        let (elf, is_malformed) = Elf::parse(data)?;
        Ok(Self {
            elf,
            data,
            is_malformed,
            max_decompressed_section_size: opts.max_decompressed_section_size,
        })
    }

    /// Tries to parse an ELF object from the given slice, with default options.
    ///
    /// Will return a partially parsed ELF object
    /// if at least the program and section headers can be parsed.
    pub fn parse(data: &'data [u8]) -> Result<Self, ElfError> {
        Self::parse_with_opts(data, ParseObjectOptions::default())
    }
    /// The container file format, which is always `FileFormat::Elf`.
    pub fn file_format(&self) -> FileFormat {
        FileFormat::Elf
    }

    /// The code identifier of this object.
    ///
    /// As opposed to Mach-O, ELF does not specify a unique ID for object files in
    /// its header. Compilers and linkers usually add either `SHT_NOTE` sections or
    /// `PT_NOTE` program header elements for this purpose.
    pub fn code_id(&self) -> Option<CodeId> {
        self.find_build_id()
            .filter(|slice| !slice.is_empty())
            .map(CodeId::from_binary)
    }

    /// The debug link of this object.
    ///
    /// The debug link is an alternative to the build id for specifying the location
    /// of an ELF's debugging information. It refers to a filename that can be used
    /// to build various debug paths where debuggers can look for the debug files.
    ///
    /// # Errors
    ///
    /// - None if there is no gnu_debuglink section
    /// - DebugLinkError if this section exists, but is malformed
    pub fn debug_link(&self) -> Result<Option<DebugLink<'_>>, DebugLinkError<'_>> {
        self.section("gnu_debuglink")
            .map(|section| DebugLink::from_data(section.data, self.endianity()))
            .transpose()
    }

    /// The binary's soname, if any.
    pub fn name(&self) -> Option<&'data str> {
        self.elf.soname
    }

    /// The debug information identifier of an ELF object.
    ///
    /// The debug identifier is a rehash of the first 16 bytes of the `code_id`, if
    /// present. Otherwise, this function will hash the first page of the `.text`
    /// section (program code) to synthesize a unique ID. This is likely not a valid
    /// UUID since was generated off a hash value.
    ///
    /// If all of the above fails, the identifier will be an empty `DebugId`.
    pub fn debug_id(&self) -> DebugId {
        // Search for a GNU build identifier node in the program headers or the
        // build ID section. If errors occur during this process, fall through
        // silently to the next method.
        if let Some(identifier) = self.find_build_id() {
            return self.compute_debug_id(identifier);
        }

        // We were not able to locate the build ID, so fall back to hashing the
        // first page of the ".text" (program code) section. This algorithm XORs
        // 16-byte chunks directly into a UUID buffer.
        if let Some(section) = self.raw_section("text") {
            let mut hash = [0; UUID_SIZE];
            for i in 0..std::cmp::min(section.data.len(), PAGE_SIZE) {
                hash[i % UUID_SIZE] ^= section.data[i];
            }

            return self.compute_debug_id(&hash);
        }

        DebugId::default()
    }

    /// The CPU architecture of this object, as specified in the ELF header.
    pub fn arch(&self) -> Arch {
        match self.elf.header.e_machine {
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
                if self.elf.header.e_flags & MIPS_64_FLAGS != 0 {
                    Arch::Mips64
                } else {
                    Arch::Mips
                }
            }
            _ => Arch::Unknown,
        }
    }

    /// The kind of this object, as specified in the ELF header.
    pub fn kind(&self) -> ObjectKind {
        const ET_SCE_DYNEXEC: u16 = 0xfe10;
        const ET_SCE_DYNAMIC: u16 = 0xfe18;

        let kind = match self.elf.header.e_type {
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
        if kind == ObjectKind::Executable && self.elf.interpreter.is_none() {
            return ObjectKind::Debug;
        }

        // The same happens for libraries. However, here we can only check for
        // a missing text section. If this still yields too many false positivies,
        // we will have to check either the size or offset of that section in
        // the future.
        if kind == ObjectKind::Library && self.raw_section("text").is_none() {
            return ObjectKind::Debug;
        }

        kind
    }

    /// The address at which the image prefers to be loaded into memory.
    ///
    /// ELF files store all internal addresses as if it was loaded at that address. When the image
    /// is actually loaded, that spot might already be taken by other images and so it must be
    /// relocated to a new address. At runtime, a relocation table manages the arithmetics behind
    /// this.
    ///
    /// Addresses used in `symbols` or `debug_session` have already been rebased relative to that
    /// load address, so that the caller only has to deal with addresses relative to the actual
    /// start of the image.
    pub fn load_address(&self) -> u64 {
        // For non-PIC executables (e_type == ET_EXEC), the load address is
        // the start address of the first PT_LOAD segment.  (ELF requires
        // the segments to be sorted by load address.)  For PIC executables
        // and dynamic libraries (e_type == ET_DYN), this address will
        // normally be zero.
        for phdr in &self.elf.program_headers {
            if phdr.p_type == elf::program_header::PT_LOAD {
                return phdr.p_vaddr;
            }
        }

        0
    }

    /// Determines whether this object exposes a public symbol table.
    pub fn has_symbols(&self) -> bool {
        !self.elf.syms.is_empty() || !self.elf.dynsyms.is_empty()
    }

    /// Returns an iterator over symbols in the public symbol table.
    pub fn symbols(&self) -> ElfSymbolIterator<'data, '_> {
        ElfSymbolIterator {
            symbols: self.elf.syms.iter(),
            strtab: &self.elf.strtab,
            dynamic_symbols: self.elf.dynsyms.iter(),
            dynamic_strtab: &self.elf.dynstrtab,
            sections: &self.elf.section_headers,
            load_addr: self.load_address(),
        }
    }

    /// Returns an ordered map of symbols in the symbol table.
    pub fn symbol_map(&self) -> SymbolMap<'data> {
        self.symbols().collect()
    }

    /// Determines whether this object contains debug information.
    pub fn has_debug_info(&self) -> bool {
        self.has_section("debug_info")
    }

    /// Constructs a debugging session.
    ///
    /// A debugging session loads certain information from the object file and creates caches for
    /// efficient access to various records in the debug information. Since this can be quite a
    /// costly process, try to reuse the debugging session as long as possible.
    ///
    /// ELF files generally use DWARF debugging information, which is also used by MachO containers
    /// on macOS.
    ///
    /// Constructing this session will also work if the object does not contain debugging
    /// information, in which case the session will be a no-op. This can be checked via
    /// [`has_debug_info`](Self::has_debug_info).
    pub fn debug_session(&self) -> Result<DwarfDebugSession<'data>, DwarfError> {
        let symbols = self.symbol_map();
        DwarfDebugSession::parse(
            self,
            symbols,
            self.load_address() as i64,
            self.kind(),
            self.arch().cpu_family(),
        )
    }

    /// Determines whether this object contains stack unwinding information.
    pub fn has_unwind_info(&self) -> bool {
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
        let has_unwind_info = |name: &str| {
            let Some((compressed, section)) = self.find_section(name) else {
                return false;
            };

            // Let's assume a section only containing a termination marker would never be compressed
            // and use the presence of the section as an indicator for unwind symbols.
            if compressed {
                return true;
            }

            section.data.len() > 4 && !section.data.starts_with(&[0, 0, 0, 0])
        };

        has_unwind_info("eh_frame") || has_unwind_info("debug_frame")
    }

    /// Determines whether this object contains embedded source.
    pub fn has_sources(&self) -> bool {
        false
    }

    /// Determines whether this object is malformed and was only partially parsed
    pub fn is_malformed(&self) -> bool {
        self.is_malformed
    }

    /// Returns the raw data of the ELF file.
    pub fn data(&self) -> &'data [u8] {
        self.data
    }

    /// Decompresses the given compressed section data, if supported.
    fn decompress_section(&self, section_data: &[u8]) -> Option<Vec<u8>> {
        enum CompressionType {
            Zlib,
            Zstd,
        }

        let (ty, size, compressed) = if section_data.starts_with(b"ZLIB") {
            // The GNU compression header is a 4 byte magic "ZLIB", followed by an 8-byte big-endian
            // size prefix of the decompressed data. This adds up to 12 bytes of GNU header.
            if section_data.len() < 12 {
                return None;
            }

            let mut size_bytes = [0; 8];
            size_bytes.copy_from_slice(&section_data[4..12]);

            (
                CompressionType::Zlib,
                u64::from_be_bytes(size_bytes),
                &section_data[12..],
            )
        } else {
            let context = self.elf.ctx;

            let compression = CompressionHeader::parse(section_data, 0, context).ok()?;
            let ty = match compression.ch_type {
                ELFCOMPRESS_ZLIB => CompressionType::Zlib,
                ELFCOMPRESS_ZSTD => CompressionType::Zstd,
                _ => {
                    return None;
                }
            };

            let compressed = &section_data[CompressionHeader::size(context)..];
            (ty, compression.ch_size, compressed)
        };

        if compressed.is_empty()
            || size > self.max_decompressed_section_size.unwrap_or(usize::MAX) as u64
        {
            return None;
        }

        let mut decompressed = Vec::new();
        let limit = size.saturating_add(1);
        match ty {
            CompressionType::Zlib => ZlibDecoder::new(compressed)
                .take(limit)
                .read_to_end(&mut decompressed),
            CompressionType::Zstd => zstd::stream::read::Decoder::with_buffer(compressed)
                .ok()?
                .take(limit)
                .read_to_end(&mut decompressed),
        }
        .ok()?;

        if decompressed.len() as u64 > size {
            return None;
        }

        Some(decompressed)
    }

    /// Locates and reads a section in an ELF binary.
    fn find_section(&self, name: &str) -> Option<(bool, DwarfSection<'data>)> {
        for header in &self.elf.section_headers {
            // The section type is usually SHT_PROGBITS, but some compilers also use
            // SHT_X86_64_UNWIND and SHT_MIPS_DWARF. We apply the same approach as elfutils,
            // matching against SHT_NOBITS, instead.
            if header.sh_type == elf::section_header::SHT_NOBITS {
                continue;
            }

            if let Some(section_name) = self.elf.shdr_strtab.get(header.sh_name) {
                let offset = header.sh_offset as usize;
                if offset == 0 {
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

                let size = header.sh_size as usize;
                let data = &self.data.get(offset..)?.get(..size)?;
                let section = DwarfSection {
                    data: Cow::Borrowed(data),
                    address: header.sh_addr,
                    offset: header.sh_offset,
                    align: header.sh_addralign,
                };

                return Some((compressed, section));
            }
        }

        None
    }

    /// Searches for a GNU build identifier node in an ELF file.
    ///
    /// Depending on the compiler and linker, the build ID can be declared in a
    /// PT_NOTE program header entry, the ".note.gnu.build-id" section, or even
    /// both.
    fn find_build_id(&self) -> Option<&'data [u8]> {
        // First, search the note program headers (PT_NOTE) for a NT_GNU_BUILD_ID.
        // We swallow all errors during this process and simply fall back to the
        // next method below.
        let mut notes = self.elf.iter_note_headers(self.data);
        while let Some(Ok(note)) = notes.next() {
            if note.n_type == elf::note::NT_GNU_BUILD_ID {
                return Some(note.desc);
            }
        }

        // Some old linkers or compilers might not output the above PT_NOTE headers.
        // In that case, search for a note section (SHT_NOTE). We are looking for a
        // note within the ".note.gnu.build-id" section. Again, swallow all errors
        // and fall through if reading the section is not possible.
        let mut notes = self.elf.iter_note_sections(self.data, ".note.gnu.build-id");
        while let Some(Ok(note)) = notes.next() {
            if note.n_type == elf::note::NT_GNU_BUILD_ID {
                return Some(note.desc);
            }
        }

        const PT_SCE_DYNLIBDATA: u32 = 0x61000000;

        for ph in &self.elf.program_headers {
            if ph.p_type == PT_SCE_DYNLIBDATA && ph.p_filesz >= 20 {
                let offset = ph.p_offset as usize;
                return self.data.get(offset..offset.saturating_add(20));
            }
        }

        None
    }

    /// Converts an ELF object identifier into a `DebugId`.
    ///
    /// The identifier data is first truncated or extended to match 16 byte size of
    /// Uuids. If the data is declared in little endian, the first three Uuid fields
    /// are flipped to match the big endian expected by the breakpad processor.
    ///
    /// The `DebugId::appendix` field is always `0` for ELF.
    fn compute_debug_id(&self, identifier: &[u8]) -> DebugId {
        // Make sure that we have exactly UUID_SIZE bytes available
        let mut data = [0; UUID_SIZE];
        let len = std::cmp::min(identifier.len(), UUID_SIZE);
        data[0..len].copy_from_slice(&identifier[0..len]);

        if self.elf.ctx.le.is_little() {
            // The file ELF file targets a little endian architecture. Convert to
            // network byte order (big endian) to match the Breakpad processor's
            // expectations. For big endian object files, this is not needed.
            data[0..4].reverse(); // uuid field 1
            data[4..6].reverse(); // uuid field 2
            data[6..8].reverse(); // uuid field 3
        }

        Uuid::from_slice(&data)
            .map(DebugId::from_uuid)
            .unwrap_or_default()
    }
}

impl fmt::Debug for ElfObject<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElfObject")
            .field("code_id", &self.code_id())
            .field("debug_id", &self.debug_id())
            .field("arch", &self.arch())
            .field("kind", &self.kind())
            .field("load_address", &format_args!("{:#x}", self.load_address()))
            .field("has_symbols", &self.has_symbols())
            .field("has_debug_info", &self.has_debug_info())
            .field("has_unwind_info", &self.has_unwind_info())
            .field("is_malformed", &self.is_malformed())
            .finish()
    }
}

impl<'slf, 'data: 'slf> AsSelf<'slf> for ElfObject<'data> {
    type Ref = ElfObject<'slf>;

    fn as_self(&'slf self) -> &'slf Self::Ref {
        self
    }
}

impl<'data> Parse<'data> for ElfObject<'data> {
    type Error = ElfError;

    fn test(data: &[u8]) -> bool {
        Self::test(data)
    }

    fn parse_with_opts(data: &'data [u8], opts: ParseObjectOptions) -> Result<Self, ElfError> {
        Self::parse_with_opts(data, opts)
    }
}

impl<'data: 'object, 'object> ObjectLike<'data, 'object> for ElfObject<'data> {
    type Error = DwarfError;
    type Session = DwarfDebugSession<'data>;
    type SymbolIterator = ElfSymbolIterator<'data, 'object>;

    fn file_format(&self) -> FileFormat {
        self.file_format()
    }

    fn code_id(&self) -> Option<CodeId> {
        self.code_id()
    }

    fn debug_id(&self) -> DebugId {
        self.debug_id()
    }

    fn arch(&self) -> Arch {
        self.arch()
    }

    fn kind(&self) -> ObjectKind {
        self.kind()
    }

    fn load_address(&self) -> u64 {
        self.load_address()
    }

    fn has_symbols(&self) -> bool {
        self.has_symbols()
    }

    fn symbols(&'object self) -> Self::SymbolIterator {
        self.symbols()
    }

    fn symbol_map(&self) -> SymbolMap<'data> {
        self.symbol_map()
    }

    fn has_debug_info(&self) -> bool {
        self.has_debug_info()
    }

    fn debug_session(&self) -> Result<Self::Session, Self::Error> {
        self.debug_session()
    }

    fn has_unwind_info(&self) -> bool {
        self.has_unwind_info()
    }

    fn has_sources(&self) -> bool {
        self.has_sources()
    }

    fn is_malformed(&self) -> bool {
        self.is_malformed()
    }
}

impl<'data> Dwarf<'data> for ElfObject<'data> {
    fn endianity(&self) -> Endian {
        if self.elf.ctx.le.is_little() {
            Endian::Little
        } else {
            Endian::Big
        }
    }

    fn raw_section(&self, name: &str) -> Option<DwarfSection<'data>> {
        let (_, section) = self.find_section(name)?;
        Some(section)
    }

    fn section(&self, name: &str) -> Option<DwarfSection<'data>> {
        let (compressed, mut section) = self.find_section(name)?;

        if compressed {
            let decompressed = self.decompress_section(&section.data)?;
            section.data = Cow::Owned(decompressed);
        }

        Some(section)
    }
}

/// An iterator over symbols in the ELF file.
///
/// Returned by [`ElfObject::symbols`].
pub struct ElfSymbolIterator<'data, 'object> {
    symbols: elf::sym::SymIterator<'data>,
    strtab: &'object LazyStrtab<'data>,
    dynamic_symbols: elf::sym::SymIterator<'data>,
    dynamic_strtab: &'object LazyStrtab<'data>,
    sections: &'object [elf::SectionHeader],
    load_addr: u64,
}

impl<'data> Iterator for ElfSymbolIterator<'data, '_> {
    type Item = Symbol<'data>;

    fn next(&mut self) -> Option<Self::Item> {
        fn get_symbols<'data>(
            symbols: &mut SymIterator,
            strtab: &LazyStrtab<'data>,
            load_addr: u64,
            sections: &[SectionHeader],
        ) -> Option<Symbol<'data>> {
            for symbol in symbols {
                // Only check for function symbols.
                if symbol.st_type() != elf::sym::STT_FUNC {
                    continue;
                }

                // Sanity check of the symbol address. Since we only intend to iterate over function
                // symbols, they need to be mapped after the image's load address.
                if symbol.st_value < load_addr {
                    continue;
                }

                let section = match symbol.st_shndx {
                    self::SHN_UNDEF => None,
                    index => sections.get(index),
                };

                // We are only interested in symbols pointing into sections with executable flag.
                if !section.is_some_and(|header| header.is_executable()) {
                    continue;
                }

                let name = strtab.get(symbol.st_name).map(Cow::Borrowed);

                return Some(Symbol {
                    name,
                    address: symbol.st_value - load_addr,
                    size: symbol.st_size,
                });
            }

            None
        }

        get_symbols(
            &mut self.symbols,
            self.strtab,
            self.load_addr,
            self.sections,
        )
        .or_else(|| {
            get_symbols(
                &mut self.dynamic_symbols,
                self.dynamic_strtab,
                self.load_addr,
                self.sections,
            )
        })
    }
}

/// Parsed debug link section.
#[derive(Debug)]
pub struct DebugLink<'data> {
    filename: Cow<'data, CStr>,
    crc: u32,
}

impl<'data> DebugLink<'data> {
    /// Attempts to parse a debug link section from its data.
    ///
    /// The expected format for the section is:
    ///
    /// - A filename, with any leading directory components removed, followed by a zero byte,
    /// - zero to three bytes of padding, as needed to reach the next four-byte boundary within the section, and
    /// - a four-byte CRC checksum, stored in the same endianness used for the executable file itself.
    ///
    /// (from <https://sourceware.org/gdb/current/onlinedocs/gdb/Separate-Debug-Files.html#index-_002egnu_005fdebuglink-sections>)
    ///
    /// # Errors
    ///
    /// If the section data is malformed, in particular:
    /// - No NUL byte delimiting the filename from the CRC
    /// - Not enough space for the CRC checksum
    pub fn from_data(
        data: Cow<'data, [u8]>,
        endianity: Endian,
    ) -> Result<Self, DebugLinkError<'data>> {
        match data {
            Cow::Owned(data) => {
                let (filename, crc) = Self::from_borrowed_data(&data, endianity)
                    .map(|(filename, crc)| (filename.to_owned(), crc))
                    .map_err(|kind| DebugLinkError {
                        kind,
                        data: Cow::Owned(data),
                    })?;
                Ok(Self {
                    filename: Cow::Owned(filename),
                    crc,
                })
            }
            Cow::Borrowed(data) => {
                let (filename, crc) =
                    Self::from_borrowed_data(data, endianity).map_err(|kind| DebugLinkError {
                        kind,
                        data: Cow::Borrowed(data),
                    })?;
                Ok(Self {
                    filename: Cow::Borrowed(filename),
                    crc,
                })
            }
        }
    }

    fn from_borrowed_data(
        data: &[u8],
        endianity: Endian,
    ) -> Result<(&CStr, u32), DebugLinkErrorKind> {
        let nul_pos = data
            .iter()
            .position(|byte| *byte == 0)
            .ok_or(DebugLinkErrorKind::MissingNul)?;

        if nul_pos + 1 == data.len() {
            return Err(DebugLinkErrorKind::MissingCrc {
                filename_len_with_nul: nul_pos + 1,
            });
        }

        let filename = &data[..nul_pos + 1];

        // let's be liberal and assume that the padding is correct and all 0s,
        // and just check that we have enough remaining length for the CRC.
        let crc = data
            .get(nul_pos + 1..)
            .and_then(|crc| crc.get(crc.len() - 4..))
            .ok_or(DebugLinkErrorKind::MissingCrc {
                filename_len_with_nul: filename.len(),
            })?;

        let crc: [u8; 4] = crc.try_into().map_err(|_| DebugLinkErrorKind::MissingCrc {
            filename_len_with_nul: filename.len(),
        })?;

        let crc = match endianity {
            Endian::Little => u32::from_le_bytes(crc),
            Endian::Big => u32::from_be_bytes(crc),
        };

        let filename =
            CStr::from_bytes_with_nul(filename).map_err(|_| DebugLinkErrorKind::MissingNul)?;

        Ok((filename, crc))
    }

    /// The debug link filename
    pub fn filename(&self) -> &CStr {
        &self.filename
    }

    /// The CRC checksum associated with the debug link file
    pub fn crc(&self) -> u32 {
        self.crc
    }
}

/// Kind of errors that can occur while parsing a debug link section.
#[derive(Debug, Error)]
pub enum DebugLinkErrorKind {
    /// No NUL byte delimiting the filename from the CRC
    #[error("missing NUL character")]
    MissingNul,
    /// Not enough space in the section data for the CRC checksum
    #[error("missing CRC")]
    MissingCrc {
        /// Size of the filename part of the section including the NUL character
        filename_len_with_nul: usize,
    },
}

/// Errors that can occur while parsing a debug link section.
#[derive(Debug, Error)]
#[error("could not parse debug link section")]
pub struct DebugLinkError<'data> {
    #[source]
    /// The kind of error that occurred.
    pub kind: DebugLinkErrorKind,
    /// The original data of the debug section.
    pub data: Cow<'data, [u8]>,
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;

    fn minimal_elf64() -> Vec<u8> {
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(b"\x7fELF");
        buf[4] = 2; // ELFCLASS64
        buf[5] = 1; // ELFDATA2LSB
        buf[6] = 1; // EV_CURRENT
        buf[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        buf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        buf[20..24].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
        buf[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
        buf
    }

    fn gnu_zlib_section(declared_size: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + payload.len());
        out.extend_from_slice(b"ZLIB");
        out.extend_from_slice(&declared_size.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn shf_compressed_section(ch_type: u32, ch_size: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(24 + payload.len());
        out.extend_from_slice(&ch_type.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // ch_reserved
        out.extend_from_slice(&ch_size.to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes()); // ch_addralign
        out.extend_from_slice(payload);
        out
    }

    fn zlib_compress(data: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn test_decompress_section_untrusted_large_declared_size() {
        let elf_bytes = minimal_elf64();
        let elf = ElfObject::parse(&elf_bytes).unwrap();

        for declared in [1u64 << 40, u64::MAX] {
            for payload in [&[][..], b"XXXX"] {
                assert!(
                    elf.decompress_section(&gnu_zlib_section(declared, payload))
                        .is_none(),
                    "GNU zlib with declared={declared}, payload_len={}",
                    payload.len()
                );
                assert!(
                    elf.decompress_section(&shf_compressed_section(
                        ELFCOMPRESS_ZLIB,
                        declared,
                        payload
                    ))
                    .is_none(),
                    "SHF zlib with declared={declared}, payload_len={}",
                    payload.len()
                );
                assert!(
                    elf.decompress_section(&shf_compressed_section(
                        ELFCOMPRESS_ZSTD,
                        declared,
                        payload
                    ))
                    .is_none(),
                    "SHF zstd with declared={declared}, payload_len={}",
                    payload.len()
                );
            }
        }
    }

    #[test]
    fn test_decompress_section_zlib_bounds() {
        let elf_bytes = minimal_elf64();
        let elf = ElfObject::parse(&elf_bytes).unwrap();

        let payload = b"hello compressed elf section";
        let compressed = zlib_compress(payload);
        let empty_compressed = zlib_compress(&[]);

        // Exact declared size and shorter-than-declared output are accepted.
        assert_eq!(
            elf.decompress_section(&gnu_zlib_section(payload.len() as u64, &compressed))
                .as_deref(),
            Some(payload.as_slice())
        );
        assert_eq!(
            elf.decompress_section(&shf_compressed_section(
                ELFCOMPRESS_ZLIB,
                payload.len() as u64 + 16,
                &compressed
            ))
            .as_deref(),
            Some(payload.as_slice())
        );

        // Valid empty stream with declared size 0 is accepted; empty raw slice is rejected.
        assert_eq!(
            elf.decompress_section(&gnu_zlib_section(0, &empty_compressed))
                .as_deref(),
            Some(&[][..])
        );
        assert!(elf.decompress_section(&gnu_zlib_section(0, &[])).is_none());

        // Streams producing more bytes than declared are rejected.
        assert!(
            elf.decompress_section(&gnu_zlib_section(payload.len() as u64 - 1, &compressed))
                .is_none()
        );
        assert!(
            elf.decompress_section(&shf_compressed_section(ELFCOMPRESS_ZLIB, 0, &compressed))
                .is_none()
        );

        // Declared sizes above `max_decompressed_section_size` (including > u32::MAX) are rejected.
        let opts = ParseObjectOptions {
            max_decompressed_section_size: Some(16),
            ..Default::default()
        };
        let limited_elf = ElfObject::parse_with_opts(&elf_bytes, opts).unwrap();
        assert!(
            limited_elf
                .decompress_section(&gnu_zlib_section(1u64 << 32, &empty_compressed))
                .is_none()
        );
        assert!(
            limited_elf
                .decompress_section(&shf_compressed_section(
                    ELFCOMPRESS_ZLIB,
                    (1u64 << 32) + 4,
                    &empty_compressed
                ))
                .is_none()
        );
    }

    #[test]
    fn test_decompress_section_zstd_streaming_and_bounds() {
        let elf_bytes = minimal_elf64();
        let elf = ElfObject::parse(&elf_bytes).unwrap();

        let payload = b"hello zstd elf section";
        let bulk_compressed = zstd::bulk::compress(payload, 1).unwrap();
        let empty_compressed = zstd::bulk::compress(&[], 1).unwrap();

        // Streaming zstd frame that omits `Frame_Content_Size` from its header.
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
        encoder.write_all(payload).unwrap();
        let streaming_compressed = encoder.finish().unwrap();
        assert_eq!(
            zstd::bulk::Decompressor::upper_bound(&streaming_compressed),
            None
        );

        // Concatenated multi-frame zstd stream.
        let mut multi_frame = zstd::bulk::compress(&payload[..10], 1).unwrap();
        multi_frame.extend_from_slice(&zstd::bulk::compress(&payload[10..], 1).unwrap());

        for (case, compressed) in [
            ("bulk", &bulk_compressed),
            ("streaming", &streaming_compressed),
            ("multi-frame", &multi_frame),
        ] {
            assert_eq!(
                elf.decompress_section(&shf_compressed_section(
                    ELFCOMPRESS_ZSTD,
                    payload.len() as u64,
                    compressed
                ))
                .as_deref(),
                Some(payload.as_slice()),
                "exact size failed for {case}"
            );
            assert_eq!(
                elf.decompress_section(&shf_compressed_section(
                    ELFCOMPRESS_ZSTD,
                    payload.len() as u64 + 16,
                    compressed
                ))
                .as_deref(),
                Some(payload.as_slice()),
                "over-declared size failed for {case}"
            );
            assert!(
                elf.decompress_section(&shf_compressed_section(
                    ELFCOMPRESS_ZSTD,
                    payload.len() as u64 - 1,
                    compressed
                ))
                .is_none(),
                "under-declared size was not rejected for {case}"
            );
        }

        // Valid empty frame with declared size 0 is accepted; empty raw slice is rejected.
        assert_eq!(
            elf.decompress_section(&shf_compressed_section(
                ELFCOMPRESS_ZSTD,
                0,
                &empty_compressed
            ))
            .as_deref(),
            Some(&[][..])
        );
        assert!(
            elf.decompress_section(&shf_compressed_section(ELFCOMPRESS_ZSTD, 0, &[]))
                .is_none()
        );
    }
}
