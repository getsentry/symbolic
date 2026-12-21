use std::io;

use goblin::container::Ctx;
use goblin::elf::note::NoteDataIterator;
use goblin::elf::{
    self, Header, ProgramHeader, SectionHeader, header, program_header, section_header,
};
use scroll::Pread;
use symbolic_common::{Arch, CodeId, DebugId};
use symbolic_debuginfo_common::elf::{self as metadata, LazyStrtab};

use crate::utils::{Prefix, invalid_data};
use crate::{ObjectKind, ReadAt};

pub struct ElfObject {
    arch: Arch,
    kind: ObjectKind,
    identifiers: Identifiers,
    has_symbols: bool,
    has_debug_info: bool,
    has_unwind_info: bool,
}

impl ElfObject {
    pub fn parse(reader: impl ReadAt, prefix: &Prefix) -> io::Result<Self> {
        let size = match prefix[header::EI_CLASS] {
            header::ELFCLASS32 => goblin::elf32::header::SIZEOF_EHDR,
            header::ELFCLASS64 => goblin::elf64::header::SIZEOF_EHDR,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let mut bytes = [0; goblin::elf64::header::SIZEOF_EHDR];
        let bytes = bytes.get_mut(..size).ok_or(io::ErrorKind::InvalidData)?;
        reader.read_exact_at(0, bytes)?;
        let header = elf::Elf::parse_header(bytes).map_err(invalid_data)?;
        let ctx = Ctx::new(
            header.container().map_err(invalid_data)?,
            header.endianness().map_err(invalid_data)?,
        );

        let programs = program_headers(&reader, &header, ctx)?;
        let sections = section_headers(&reader, &header, ctx)?;
        let names = match sections.get(header.e_shstrndx as usize) {
            Some(sh) if sh.sh_type != section_header::SHT_NULL => {
                read(&reader, sh.sh_offset, sh.sh_size)?
            }
            _ => Vec::new(),
        };
        let elf = Elf {
            reader,
            ctx,
            programs,
            sections,
            names: LazyStrtab::from_bytes(&names),
        };

        Ok(Self {
            arch: metadata::arch(&header),
            kind: metadata::kind(&header, elf.has_interpreter()?, || {
                elf.find("text").is_some()
            }),
            identifiers: elf.identifiers()?,
            has_symbols: elf.has_symbols()?,
            has_debug_info: elf.find("debug_info").is_some(),
            has_unwind_info: elf.has_unwind_info()?,
        })
    }

    pub fn arch(&self) -> Arch {
        self.arch
    }

    pub fn kind(&self) -> ObjectKind {
        self.kind
    }

    pub fn debug_id(&self) -> DebugId {
        self.identifiers.debug_id
    }

    pub fn code_id(&self) -> Option<CodeId> {
        self.identifiers.code_id.clone()
    }

    pub fn has_symbols(&self) -> bool {
        self.has_symbols
    }

    pub fn has_debug_info(&self) -> bool {
        self.has_debug_info
    }

    pub fn has_unwind_info(&self) -> bool {
        self.has_unwind_info
    }

    pub fn has_sources(&self) -> bool {
        false
    }
}

struct Identifiers {
    debug_id: DebugId,
    code_id: Option<CodeId>,
}

impl Identifiers {
    fn from_build_id(id: &[u8], ctx: Ctx) -> Self {
        Self {
            debug_id: metadata::debug_id(id, ctx),
            code_id: metadata::code_id(Some(id)),
        }
    }
}

// The reader and header tables are only needed while collecting metadata.
struct Elf<'a, R> {
    reader: R,
    ctx: Ctx,
    programs: Vec<ProgramHeader>,
    sections: Vec<SectionHeader>,
    names: LazyStrtab<'a>,
}

impl<R: ReadAt> Elf<'_, R> {
    fn find(&self, name: &str) -> Option<(bool, &SectionHeader)> {
        metadata::find_section(&self.sections, &self.names, name)
    }

    fn has_interpreter(&self) -> io::Result<bool> {
        let interpreter = self
            .programs
            .iter()
            .rfind(|ph| ph.p_type == program_header::PT_INTERP && ph.p_filesz != 0);
        let Some(ph) = interpreter else {
            return Ok(false);
        };
        let bytes = read(&self.reader, ph.p_offset, ph.p_filesz - 1)?;
        Ok(std::str::from_utf8(&bytes).is_ok())
    }

    fn has_symbols(&self) -> io::Result<bool> {
        if self.sections.iter().any(|sh| {
            matches!(
                sh.sh_type,
                section_header::SHT_SYMTAB | section_header::SHT_DYNSYM
            ) && sh.sh_entsize != 0
                && sh.sh_size >= sh.sh_entsize
        }) {
            return Ok(true);
        }

        // Section headers can be stripped. In that case the dynamic linker
        // still locates the symbol table through the dynamic segment.
        let Some(ph) = self
            .programs
            .iter()
            .find(|ph| ph.p_type == program_header::PT_DYNAMIC && ph.p_filesz != 0)
        else {
            return Ok(false);
        };
        let bytes = read(&self.reader, ph.p_offset, ph.p_filesz)?;
        let mut relative = ph.clone();
        relative.p_offset = 0;
        let dynamic = elf::Dynamic::parse(&bytes, &[relative], self.ctx)
            .map_err(invalid_data)?
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(dynamic
            .dyns
            .iter()
            .any(|entry| entry.d_tag == elf::dynamic::DT_SYMTAB))
    }

    fn has_unwind_info(&self) -> io::Result<bool> {
        for name in ["eh_frame", "debug_frame"] {
            let Some((compressed, section)) = self.find(name) else {
                continue;
            };
            let size = if compressed {
                0
            } else {
                section.sh_size.min(5)
            };
            let data = read(&self.reader, section.sh_offset, size)?;
            if metadata::has_unwind_info(compressed, &data) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn identifiers(&self) -> io::Result<Identifiers> {
        for ph in self
            .programs
            .iter()
            .filter(|ph| ph.p_type == program_header::PT_NOTE)
        {
            if let Some(ids) = self.note_ids(ph.p_offset, ph.p_filesz, ph.p_align)? {
                return Ok(ids);
            }
        }

        for sh in self
            .sections
            .iter()
            .filter(|sh| metadata::is_build_id_section(sh, &self.names))
        {
            if let Some(ids) = self.note_ids(sh.sh_offset, sh.sh_size, sh.sh_addralign)? {
                return Ok(ids);
            }
        }

        if let Some(offset) = metadata::sce_build_id_offset(&self.programs) {
            let id = read(&self.reader, offset, metadata::SCE_BUILD_ID_SIZE as u64)?;
            return Ok(Identifiers::from_build_id(&id, self.ctx));
        }

        let debug_id = match self.find("text") {
            Some((_, sh)) => {
                let text = read(
                    &self.reader,
                    sh.sh_offset,
                    sh.sh_size.min(metadata::PAGE_SIZE as u64),
                )?;
                metadata::debug_id_from_text(&text, self.ctx)
            }
            None => DebugId::default(),
        };
        Ok(Identifiers {
            debug_id,
            code_id: None,
        })
    }

    fn note_ids(&self, offset: u64, size: u64, align: u64) -> io::Result<Option<Identifiers>> {
        let data = read(&self.reader, offset, size)?;
        let notes = NoteDataIterator {
            data: &data,
            offset: 0,
            size: data.len(),
            ctx: (usize::try_from(align).map_err(invalid_data)?, self.ctx),
        };
        Ok(metadata::build_id(notes).map(|id| Identifiers::from_build_id(id, self.ctx)))
    }
}

fn program_headers(
    reader: &impl ReadAt,
    header: &Header,
    ctx: Ctx,
) -> io::Result<Vec<ProgramHeader>> {
    let count = header.e_phnum as usize;
    let size = count * ProgramHeader::size(ctx);
    let bytes = read(reader, header.e_phoff, size as u64)?;
    ProgramHeader::parse(&bytes, 0, count, ctx).map_err(invalid_data)
}

fn section_headers(
    reader: &impl ReadAt,
    header: &Header,
    ctx: Ctx,
) -> io::Result<Vec<SectionHeader>> {
    let offset = header.e_shoff;
    if offset == 0 {
        return Ok(Vec::new());
    }
    let entry_size = SectionHeader::size(ctx) as u64;
    let mut count = u64::from(header.e_shnum);
    if count == 0 {
        // Extended section counts are stored in section zero.
        let first = read(reader, offset, entry_size)?;
        count = first
            .pread_with::<SectionHeader>(0, ctx)
            .map_err(invalid_data)?
            .sh_size;
    }
    let size = count
        .checked_mul(entry_size)
        .ok_or(io::ErrorKind::InvalidData)?;
    let bytes = read(reader, offset, size)?;
    SectionHeader::parse_from(
        &bytes,
        0,
        usize::try_from(count).map_err(invalid_data)?,
        ctx,
    )
    .map_err(invalid_data)
}

// Read large ranges incrementally so a truncated input cannot trigger
// a large allocation from a single untrusted header field.
fn read(reader: &impl ReadAt, offset: u64, size: u64) -> io::Result<Vec<u8>> {
    offset.checked_add(size).ok_or(io::ErrorKind::InvalidData)?;
    let size = usize::try_from(size).map_err(invalid_data)?;
    let mut bytes = Vec::new();
    while bytes.len() < size {
        let start = bytes.len();
        let len = (size - start).min(64 * 1024);
        bytes.try_reserve(len)?;
        bytes.resize(start + len, 0);
        reader.read_exact_at(
            offset + start as u64,
            bytes.get_mut(start..).ok_or(io::ErrorKind::InvalidData)?,
        )?;
    }
    Ok(bytes)
}
