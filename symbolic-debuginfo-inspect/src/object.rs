use std::{fmt, io};

use symbolic_common::{Arch, CodeId, DebugId};

use crate::elf::ElfObject;
use crate::macho::MachObject;
use crate::pdb::PdbObject;
use crate::{FileFormat, ObjectKind, ReadAt, utils};

enum ObjectInner<R> {
    Elf(ElfObject),
    MachO(MachObject<R>),
    Pdb(PdbObject<R>),
}

/// An object containing debug information.
pub struct Object<R>(ObjectInner<R>);

impl<R: ReadAt> Object<R> {
    /// Tries to parse a supported object from the given reader.
    ///
    /// The reader can supply a standalone object or an uncompressed archive member.
    /// ELF metadata is read during parsing. Mach-O commands and PDB streams are read on demand.
    pub fn parse(reader: R) -> io::Result<Self> {
        let prefix = utils::parse_prefix(&reader)?;
        let inner = match symbolic_debuginfo_common::peek_object(&prefix) {
            FileFormat::Elf => ObjectInner::Elf(ElfObject::parse(reader, &prefix)?),
            FileFormat::MachO => ObjectInner::MachO(MachObject::parse(reader, &prefix)?),
            FileFormat::Pdb => ObjectInner::Pdb(PdbObject::parse(reader)),
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        Ok(Self(inner))
    }

    /// The container format of this file.
    pub fn file_format(&self) -> FileFormat {
        match self.0 {
            ObjectInner::Elf(_) => FileFormat::Elf,
            ObjectInner::MachO(_) => FileFormat::MachO,
            ObjectInner::Pdb(_) => FileFormat::Pdb,
        }
    }

    /// The debug information identifier of this object.
    pub fn debug_id(&self) -> io::Result<DebugId> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.debug_id()),
            ObjectInner::MachO(object) => object.debug_id(),
            ObjectInner::Pdb(object) => object.debug_id(),
        }
    }

    /// The code identifier of this object.
    ///
    /// The identifier can be `None` if it cannot be determined from the object file, for instance,
    /// because the identifier was stripped in the build process.
    pub fn code_id(&self) -> io::Result<Option<CodeId>> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.code_id()),
            ObjectInner::MachO(object) => object.code_id(),
            ObjectInner::Pdb(object) => Ok(object.code_id()),
        }
    }

    /// The CPU architecture of this object.
    pub fn arch(&self) -> io::Result<Arch> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.arch()),
            ObjectInner::MachO(object) => Ok(object.arch()),
            ObjectInner::Pdb(object) => object.arch(),
        }
    }

    /// The kind of this object.
    pub fn kind(&self) -> io::Result<ObjectKind> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.kind()),
            ObjectInner::MachO(object) => Ok(object.kind()),
            ObjectInner::Pdb(object) => Ok(object.kind()),
        }
    }

    /// Determines whether this object exposes a public symbol table.
    pub fn has_symbols(&self) -> io::Result<bool> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.has_symbols()),
            ObjectInner::MachO(object) => object.has_symbols(),
            ObjectInner::Pdb(object) => Ok(object.has_symbols()),
        }
    }

    /// Determines whether this object contains debug information.
    pub fn has_debug_info(&self) -> io::Result<bool> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.has_debug_info()),
            ObjectInner::MachO(object) => object.has_debug_info(),
            ObjectInner::Pdb(object) => Ok(object.has_debug_info()),
        }
    }

    /// Determines whether this object contains stack unwinding information.
    pub fn has_unwind_info(&self) -> io::Result<bool> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.has_unwind_info()),
            ObjectInner::MachO(object) => object.has_unwind_info(),
            ObjectInner::Pdb(object) => object.has_unwind_info(),
        }
    }

    /// Determines whether this object contains embedded sources.
    pub fn has_sources(&self) -> io::Result<bool> {
        match &self.0 {
            ObjectInner::Elf(object) => Ok(object.has_sources()),
            ObjectInner::MachO(object) => Ok(object.has_sources()),
            ObjectInner::Pdb(object) => Ok(object.has_sources()),
        }
    }
}

impl<R: ReadAt> fmt::Debug for Object<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Object")
            .field("format", &self.file_format())
            .finish_non_exhaustive()
    }
}
