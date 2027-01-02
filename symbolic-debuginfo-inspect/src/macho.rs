use std::io;
use std::sync::OnceLock;

use goblin::container::Ctx;
use goblin::mach::{self, fat, header::Header, load_command as lc, segment::Section};
use scroll::Pread;
use scroll::ctx::SizeWith;
use symbolic_common::{Arch, CodeId, DebugId, Uuid};
use symbolic_debuginfo_common::macho;

use crate::utils::Prefix;
use crate::{FileFormat, ObjectDescriptor, ObjectKind, ReadAt};

fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

pub struct MachArchive<R> {
    reader: R,
    narches: Option<usize>,
}

impl<R: ReadAt> MachArchive<R> {
    pub fn parse(reader: R, prefix: &Prefix) -> io::Result<Self> {
        if macho::is_fat(prefix) != Some(true) {
            return Ok(Self {
                reader,
                narches: None,
            });
        }

        let mach::Mach::Fat(archive) = mach::Mach::parse(prefix).map_err(invalid_data)? else {
            return Err(invalid_data("expected a fat Mach-O archive"));
        };

        Ok(Self {
            reader,
            narches: Some(archive.narches),
        })
    }

    pub fn objects(&self) -> MachObjectIterator<'_, R> {
        MachObjectIterator {
            archive: self,
            indices: 0..self.narches.unwrap_or(1),
        }
    }

    fn descriptor(&self, index: usize) -> io::Result<ObjectDescriptor> {
        if self.narches.is_none() {
            return Ok(ObjectDescriptor {
                format: FileFormat::MachO,
                offset: 0,
                size: None,
                compression: None,
            });
        }

        let start = fat::SIZEOF_FAT_HEADER + index * fat::SIZEOF_FAT_ARCH;
        let mut bytes = [0; fat::SIZEOF_FAT_ARCH];
        self.reader.read_exact_at(start as u64, &mut bytes)?;

        let arch = fat::FatArch::parse(&bytes, 0).map_err(invalid_data)?;
        Ok(ObjectDescriptor {
            format: FileFormat::MachO,
            offset: u64::from(arch.offset),
            size: Some(u64::from(arch.size)),
            compression: None,
        })
    }
}

pub struct MachObjectIterator<'a, R> {
    archive: &'a MachArchive<R>,
    indices: std::ops::Range<usize>,
}

impl<R: ReadAt> Iterator for MachObjectIterator<'_, R> {
    type Item = io::Result<ObjectDescriptor>;

    fn next(&mut self) -> Option<Self::Item> {
        self.indices
            .next()
            .map(|index| self.archive.descriptor(index))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.indices.size_hint()
    }
}

impl<R: ReadAt> ExactSizeIterator for MachObjectIterator<'_, R> {}
impl<R: ReadAt> std::iter::FusedIterator for MachObjectIterator<'_, R> {}

fn context(prefix: &Prefix) -> io::Result<Ctx> {
    mach::parse_magic_and_ctx(prefix, 0)
        .map_err(invalid_data)?
        .1
        .ok_or_else(|| invalid_data("invalid Mach-O magic"))
}

// Goblin needs a contiguous prefix and allocates a LoadCommand for each entry.
// Limit both independently before allocating anything based on the header.
const MAX_LOAD_COMMAND_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOAD_COMMANDS: usize = 65_536;

pub struct MachObject<R> {
    reader: R,
    header: Header,
    ctx: Ctx,
    metadata: OnceLock<Option<Metadata>>,
}

impl<R: ReadAt> MachObject<R> {
    pub fn parse(reader: R, prefix: &Prefix) -> io::Result<Self> {
        let ctx = context(prefix)?;
        // Goblin needs a buffer large enough for a 64-bit header even for 32-bit files.
        const _: () = assert!(size_of::<Prefix>() >= mach::header::SIZEOF_HEADER_64);
        let header: Header = prefix.pread_with(0, ctx).map_err(invalid_data)?;
        if header.ncmds > header.sizeofcmds as usize / lc::SIZEOF_LOAD_COMMAND {
            return Err(invalid_data("too many Mach-O load commands"));
        }
        Ok(Self {
            reader,
            header,
            ctx,
            metadata: OnceLock::new(),
        })
    }

    pub fn debug_id(&self) -> io::Result<DebugId> {
        Ok(macho::debug_id(self.metadata()?.uuid))
    }

    pub fn code_id(&self) -> io::Result<Option<CodeId>> {
        Ok(macho::code_id(self.metadata()?.uuid))
    }

    pub fn arch(&self) -> Arch {
        macho::arch(&self.header)
    }

    pub fn kind(&self) -> ObjectKind {
        macho::kind(&self.header)
    }

    pub fn has_symbols(&self) -> io::Result<bool> {
        Ok(self.metadata()?.has_symbols)
    }

    pub fn has_debug_info(&self) -> io::Result<bool> {
        Ok(self.metadata()?.has_debug_info)
    }

    pub fn has_unwind_info(&self) -> io::Result<bool> {
        Ok(self.metadata()?.has_unwind_info)
    }

    pub fn has_sources(&self) -> bool {
        false
    }

    fn metadata(&self) -> io::Result<&Metadata> {
        self.metadata
            .get_or_init(|| self.load_metadata())
            .as_ref()
            .ok_or_else(|| invalid_data("failed to load Mach-O commands"))
    }

    fn load_metadata(&self) -> Option<Metadata> {
        let size = self.header.sizeofcmds as usize;
        if size > MAX_LOAD_COMMAND_BYTES || self.header.ncmds > MAX_LOAD_COMMANDS {
            return None;
        }
        if self.header.ncmds == 0 {
            return Some(Metadata::default());
        }

        // The payloads referenced by the load commands are intentionally absent,
        // so a strict parse would fail.
        let start = Header::size_with(&self.ctx);
        let mut bytes = vec![0; start + size];
        self.reader.read_exact_at(0, &mut bytes).ok()?;
        Metadata::parse(&bytes, self.ctx)
    }
}

/// Only retain the metadata. The load command bytes can be discarded after one pass.
#[derive(Debug, Default)]
struct Metadata {
    uuid: Option<Uuid>,
    has_symbols: bool,
    has_debug_info: bool,
    has_unwind_info: bool,
}

impl Metadata {
    fn parse(bytes: &[u8], ctx: Ctx) -> Option<Self> {
        use lc::CommandVariant;

        let object = mach::MachO::parse_lossy(bytes, 0).ok()?;
        let mut has_symbols = false;
        for cmd in &object.load_commands {
            // Goblin decodes from the remaining buffer, even if cmdsize is too small.
            let minimum = match &cmd.command {
                CommandVariant::Uuid(_) => lc::SIZEOF_UUID_COMMAND,
                CommandVariant::Symtab(sym) => {
                    if sym.stroff < sym.symoff {
                        return None;
                    }
                    // A lossy parse can omit the symbol table when its data is outside the prefix.
                    has_symbols = true;
                    lc::SIZEOF_SYMTAB_COMMAND
                }
                _ => lc::SIZEOF_LOAD_COMMAND,
            };
            if cmd.command.cmdsize() < minimum {
                return None;
            }
        }

        for segment in &object.segments {
            if object.is_64 != (segment.cmd == lc::LC_SEGMENT_64) {
                return None;
            }
            segment.fileoff.checked_add(segment.filesize)?;
            // Goblin's iterator reads from the whole prefix. Keep it within this command.
            let required = mach::segment::Segment::size_with(&ctx) as u64
                + u64::from(segment.nsects) * Section::size_with(&ctx) as u64;
            if required > u64::from(segment.cmdsize) {
                return None;
            }
        }

        Some(Self {
            uuid: macho::find_uuid(&object),
            has_symbols,
            has_debug_info: macho::has_debug_info(&object).ok()?,
            has_unwind_info: macho::has_unwind_info(&object).ok()?,
        })
    }
}
