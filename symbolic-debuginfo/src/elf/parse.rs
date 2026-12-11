use core::cmp;

use goblin::container::Ctx;
use goblin::elf::note::{NoteDataIterator, NoteIterator};
use goblin::elf::{self, Header, ProgramHeader, SectionHeader, Symtab};
use goblin::strtab::Strtab;
use scroll::Pread;

use super::ElfError;

/// This is a minimal version of [`goblin::elf::Elf`] only containing information required by `symbolic`.
pub struct Elf<'data> {
    /// The ELF header, which provides a rudimentary index into the rest of the binary
    pub header: Header,
    /// The program headers; they primarily tell the kernel and the dynamic linker
    /// how to load this binary
    pub program_headers: Vec<ProgramHeader>,
    /// The sections headers. These are strippable, never count on them being
    /// here unless you're a static linker!
    pub section_headers: Vec<SectionHeader>,
    /// The section header string table
    pub shdr_strtab: LazyStrtab<'data>,
    /// The string table for the dynamically accessible symbols
    pub dynstrtab: LazyStrtab<'data>,
    /// The dynamically accessible symbols, i.e., exports, imports.
    /// This is what the dynamic linker uses to dynamically load and link your binary,
    /// or find imported symbols for binaries which dynamically link against your library
    pub dynsyms: Symtab<'data>,
    /// The debugging symbol table
    pub syms: Symtab<'data>,
    /// The string table for the symbol table
    pub strtab: LazyStrtab<'data>,
    /// The binary's soname, if it has one
    pub soname: Option<&'data str>,
    /// The binary's program interpreter (e.g., dynamic linker), if it has one
    pub interpreter: Option<&'data str>,
    /// A binary parsing context, including the container size and underlying byte endianness
    pub ctx: Ctx,
}

impl<'data> Elf<'data> {
    /// Tries to parse an ELF object from the given slice.
    ///
    /// Will return a partially parsed ELF object
    /// if at least the program and section headers can be parsed.
    pub fn parse(data: &'data [u8]) -> Result<(Self, bool), ElfError> {
        let header: Header = data
            .pread(0)
            .map_err(|_| ElfError::new("ELF header unreadable"))?;
        let ctx = Ctx::new(
            header
                .container()
                .map_err(|_| ElfError::new("cannot parse ELF header"))?,
            header
                .endianness()
                .map_err(|_| ElfError::new("cannot parse ELF header"))?,
        );
        let mut obj = Self {
            header,
            program_headers: Vec::new(),
            section_headers: Vec::new(),
            shdr_strtab: LazyStrtab::default(),
            dynstrtab: LazyStrtab::default(),
            dynsyms: Symtab::default(),
            syms: Symtab::default(),
            strtab: LazyStrtab::default(),
            soname: None,
            interpreter: None,
            ctx,
        };

        macro_rules! return_partial_on_err {
            ($parse_func:expr) => {
                if let Ok(expected) = $parse_func {
                    expected
                } else {
                    return Ok((obj, true));
                }
            };
        }

        obj.program_headers =
            ProgramHeader::parse(data, header.e_phoff as usize, header.e_phnum as usize, ctx)
                .map_err(|_| ElfError::new("unable to parse program headers"))?;

        for ph in &obj.program_headers {
            if ph.p_type == elf::program_header::PT_INTERP && ph.p_filesz != 0 {
                let count = (ph.p_filesz - 1) as usize;
                let offset = ph.p_offset as usize;
                obj.interpreter = data
                    .pread_with::<&str>(offset, ::scroll::ctx::StrCtx::Length(count))
                    .ok();
            }
        }

        obj.section_headers =
            SectionHeader::parse(data, header.e_shoff as usize, header.e_shnum as usize, ctx)
                .map_err(|_| ElfError::new("unable to parse section headers"))?;

        let get_strtab = |section_headers: &[SectionHeader], section_idx: usize| {
            if section_idx >= section_headers.len() {
                // FIXME: warn! here
                Ok(Default::default())
            } else {
                let shdr = &section_headers[section_idx];
                shdr.check_size(data.len())?;
                LazyStrtab::new(data, shdr.sh_offset as usize, shdr.sh_size as usize, 0x0)
            }
        };

        let strtab_idx = header.e_shstrndx as usize;
        obj.shdr_strtab = return_partial_on_err!(get_strtab(&obj.section_headers, strtab_idx));

        for shdr in &obj.section_headers {
            if shdr.sh_type == elf::section_header::SHT_SYMTAB {
                let count = shdr.sh_size.checked_div(shdr.sh_entsize).unwrap_or(0);
                obj.syms = return_partial_on_err!(Symtab::parse(
                    data,
                    shdr.sh_offset as usize,
                    count as usize,
                    ctx
                ));

                obj.strtab =
                    return_partial_on_err!(get_strtab(&obj.section_headers, shdr.sh_link as usize));
            }
        }

        let dynamic = return_partial_on_err!(elf::Dynamic::parse(data, &obj.program_headers, ctx));
        if let Some(dynamic) = dynamic {
            let dyn_info = &dynamic.info;
            obj.dynstrtab =
                return_partial_on_err!(LazyStrtab::new(data, dyn_info.strtab, dyn_info.strsz, 0x0));

            if dyn_info.soname != 0 {
                // FIXME: warn! here
                obj.soname = obj.dynstrtab.get(dyn_info.soname);
            }
            // parse the dynamic relocations
            let dynrelas = return_partial_on_err!(elf::RelocSection::parse(
                data,
                dyn_info.rela,
                dyn_info.relasz,
                true,
                ctx
            ));
            let dynrels = return_partial_on_err!(elf::RelocSection::parse(
                data,
                dyn_info.rel,
                dyn_info.relsz,
                false,
                ctx
            ));
            let is_rela = dyn_info.pltrel == elf::dynamic::DT_RELA;
            let pltrelocs = return_partial_on_err!(elf::RelocSection::parse(
                data,
                dyn_info.jmprel,
                dyn_info.pltrelsz,
                is_rela,
                ctx
            ));

            let mut num_syms = if let Some(gnu_hash) = dyn_info.gnu_hash {
                return_partial_on_err!(Self::gnu_hash_len(data, gnu_hash as usize, ctx))
            } else if let Some(hash) = dyn_info.hash {
                return_partial_on_err!(Self::hash_len(data, hash as usize, header.e_machine, ctx))
            } else {
                0
            };
            let max_reloc_sym = dynrelas
                .iter()
                .chain(dynrels.iter())
                .chain(pltrelocs.iter())
                .fold(0, |num, reloc| cmp::max(num, reloc.r_sym));
            if max_reloc_sym != 0 {
                num_syms = cmp::max(num_syms, max_reloc_sym + 1);
            }

            obj.dynsyms =
                return_partial_on_err!(Symtab::parse(data, dyn_info.symtab, num_syms, ctx));
        }

        // If the dynamic symbol table is empty, try finding a SHT_DYNSYM section in the section headers.
        // See https://refspecs.linuxfoundation.org/LSB_2.1.0/LSB-Core-generic/LSB-Core-generic/elftypes.html:
        //
        // > This section holds a minimal set of symbols adequate for dynamic linking. See also SHT_SYMTAB. Currently, an object file may have either a section of SHT_SYMTAB type or a section of SHT_DYNSYM type, but not both.
        if obj.dynsyms.is_empty()
            && let Some(shdr) = obj
                .section_headers
                .iter()
                .find(|h| h.sh_type == elf::section_header::SHT_DYNSYM)
        {
            let count = shdr.sh_size.checked_div(shdr.sh_entsize).unwrap_or(0);
            obj.dynsyms = return_partial_on_err!(Symtab::parse(
                data,
                shdr.sh_offset as usize,
                count as usize,
                ctx
            ));

            obj.dynstrtab =
                return_partial_on_err!(get_strtab(&obj.section_headers, shdr.sh_link as usize));
        }

        for section in &obj.section_headers {
            let is_rela = section.sh_type == elf::section_header::SHT_RELA;
            if is_rela || section.sh_type == elf::section_header::SHT_REL {
                return_partial_on_err!(section.check_size(data.len()));
                return_partial_on_err!(elf::RelocSection::parse(
                    data,
                    section.sh_offset as usize,
                    section.sh_size as usize,
                    is_rela,
                    ctx,
                ));
            }
        }

        let _ = return_partial_on_err!(elf::symver::VersymSection::parse(
            data,
            &obj.section_headers,
            ctx
        ));
        let _ = return_partial_on_err!(elf::symver::VerdefSection::parse(
            data,
            &obj.section_headers,
            ctx
        ));
        let _ = return_partial_on_err!(elf::symver::VerneedSection::parse(
            data,
            &obj.section_headers,
            ctx
        ));

        Ok((obj, false))
    }

    // Pulled from https://github.com/m4b/goblin/blob/master/src/elf/mod.rs#L393-L424 as it
    // currently isn't public, but we need this to parse an ELF.
    pub fn gnu_hash_len(bytes: &[u8], offset: usize, ctx: Ctx) -> goblin::error::Result<usize> {
        let buckets_num = bytes.pread_with::<u32>(offset, ctx.le)? as usize;
        let min_chain = bytes.pread_with::<u32>(offset + 4, ctx.le)? as usize;
        let bloom_size = bytes.pread_with::<u32>(offset + 8, ctx.le)? as usize;
        // We could handle min_chain==0 if we really had to, but it shouldn't happen.
        if buckets_num == 0 || min_chain == 0 || bloom_size == 0 {
            return Err(goblin::error::Error::Malformed(format!(
                "Invalid DT_GNU_HASH: buckets_num={buckets_num} min_chain={min_chain} bloom_size={bloom_size}"
            )));
        }
        // Find the last bucket.
        let buckets_offset = offset + 16 + bloom_size * if ctx.container.is_big() { 8 } else { 4 };
        let mut max_chain = 0;
        for bucket in 0..buckets_num {
            let chain = bytes.pread_with::<u32>(buckets_offset + bucket * 4, ctx.le)? as usize;
            if max_chain < chain {
                max_chain = chain;
            }
        }
        if max_chain < min_chain {
            return Ok(0);
        }
        // Find the last chain within the bucket.
        let mut chain_offset = buckets_offset + buckets_num * 4 + (max_chain - min_chain) * 4;
        loop {
            let hash = bytes.pread_with::<u32>(chain_offset, ctx.le)?;
            max_chain += 1;
            chain_offset += 4;
            if hash & 1 != 0 {
                return Ok(max_chain);
            }
        }
    }

    // Pulled from https://github.com/m4b/goblin/blob/master/src/elf/mod.rs#L426-L434 as it
    // currently isn't public, but we need this to parse an ELF.
    pub fn hash_len(
        bytes: &[u8],
        offset: usize,
        machine: u16,
        ctx: Ctx,
    ) -> goblin::error::Result<usize> {
        // Based on readelf code.
        let nchain = if (machine == elf::header::EM_FAKE_ALPHA || machine == elf::header::EM_S390)
            && ctx.container.is_big()
        {
            bytes.pread_with::<u64>(offset.saturating_add(4), ctx.le)? as usize
        } else {
            bytes.pread_with::<u32>(offset.saturating_add(4), ctx.le)? as usize
        };
        Ok(nchain)
    }

    pub fn iter_note_headers(&self, data: &'data [u8]) -> NoteIterator<'data> {
        let iters = self
            .program_headers
            .iter()
            .filter(|header| header.p_type == elf::program_header::PT_NOTE)
            .map(|header| {
                let offset = header.p_offset as usize;
                NoteDataIterator {
                    data,
                    offset,
                    size: offset.saturating_add(header.p_filesz as usize),
                    ctx: (header.p_align as usize, self.ctx),
                }
            })
            .collect();

        NoteIterator { iters, index: 0 }
    }

    pub fn iter_note_sections(&self, data: &'data [u8], section_name: &str) -> NoteIterator<'data> {
        let iters = self
            .section_headers
            .iter()
            .filter(|header| {
                header.sh_type == elf::section_header::SHT_NOTE
                    && self.shdr_strtab.get(header.sh_name) == Some(section_name)
            })
            .map(|header| {
                let offset = header.sh_offset as usize;
                NoteDataIterator {
                    data,
                    offset,
                    size: offset.saturating_add(header.sh_size as usize),
                    ctx: (header.sh_addralign as usize, self.ctx),
                }
            })
            .collect();

        NoteIterator { iters, index: 0 }
    }
}

/// Similar to [`Strtab`] but is lazily parsed.
#[derive(Default)]
pub struct LazyStrtab<'a>(Strtab<'a>);

impl<'a> LazyStrtab<'a> {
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
