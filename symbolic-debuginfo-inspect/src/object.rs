use std::io;

use symbolic_common::{Arch, CodeId, DebugId};

use crate::{FileFormat, ObjectKind, ReadAt, Reader};

/// An object containing debug information.
#[derive(Debug)]
pub struct Object<R> {
    reader: Reader<R>,
    format: FileFormat,
}

impl<R: ReadAt> Object<R> {
    /// Tries to parse a supported object from the given reader.
    ///
    /// The reader can supply a standalone object or an uncompressed archive member.
    pub fn parse(_reader: Reader<R>) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// The container format of this file.
    pub fn file_format(&self) -> FileFormat {
        self.format
    }

    /// The debug information identifier of this object.
    pub fn debug_id(&self) -> io::Result<DebugId> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// The code identifier of this object.
    ///
    /// The identifier can be `None` if it cannot be determined from the object file, for instance,
    /// because the identifier was stripped in the build process.
    pub fn code_id(&self) -> io::Result<Option<CodeId>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// The CPU architecture of this object.
    pub fn arch(&self) -> io::Result<Arch> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// The kind of this object.
    pub fn kind(&self) -> io::Result<ObjectKind> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Determines whether this object exposes a public symbol table.
    pub fn has_symbols(&self) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Determines whether this object contains debug information.
    pub fn has_debug_info(&self) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Determines whether this object contains stack unwinding information.
    pub fn has_unwind_info(&self) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Determines whether this object contains embedded sources.
    pub fn has_sources(&self) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Borrows the reader over the object.
    pub fn reader(&self) -> &Reader<R> {
        &self.reader
    }

    /// Consumes the object and returns its reader.
    pub fn into_reader(self) -> Reader<R> {
        self.reader
    }
}
