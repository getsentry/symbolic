use std::io;

use crate::{FileFormat, ReadAt, Reader};

/// A generic archive that can contain one or more object files.
///
/// Mach objects can either be single object files or so-called _fat_ files that contain
/// one object per architecture.
#[derive(Debug)]
pub struct Archive {
    format: FileFormat,
    objects: Vec<ObjectDescriptor>,
}

impl Archive {
    /// Tries to infer the object archive type from the start of the given buffer.
    pub fn peek(data: &[u8]) -> FileFormat {
        symbolic_debuginfo_common::peek_archive(data)
    }

    /// Tries to parse a generic archive from the given reader.
    ///
    /// Discovers objects without decompressing them or retaining the reader.
    pub fn parse(_reader: &Reader<impl ReadAt>) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// The container format of this file.
    pub fn file_format(&self) -> FileFormat {
        self.format
    }

    /// Returns the number of objects in this archive.
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Returns descriptors for all objects contained in this archive.
    ///
    /// Descriptors are in archive order. A child range may overlap its parent.
    pub fn objects(&self) -> &[ObjectDescriptor] {
        &self.objects
    }
}

/// Location of an object in the original input to [`Archive::parse`].
#[derive(Clone, Copy, Debug)]
pub struct ObjectDescriptor {
    format: FileFormat,
    offset: u64,
    size: u64,
    compression: Option<Compression>,
}

impl ObjectDescriptor {
    /// The format of the uncompressed object.
    pub fn file_format(&self) -> FileFormat {
        self.format
    }

    /// Byte offset of the stored payload relative to the start of the archive.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Size of the stored payload in bytes, before decompression.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The compression applied to the object.
    pub fn compression(&self) -> Option<Compression> {
        self.compression
    }
}

/// Compression applied to an object's stored bytes.
#[derive(Clone, Copy, Debug)]
pub struct Compression {
    name: &'static str,
    uncompressed_size: u64,
}

impl Compression {
    /// The name of the compression algorithm.
    ///
    /// May be `None` if the exact compression algorithm is not known.
    pub fn name(&self) -> Option<&'static str> {
        Some(self.name)
    }

    /// Declared output size in bytes.
    ///
    /// Callers must independently limit actual output.
    pub fn uncompressed_size(&self) -> Option<u64> {
        Some(self.uncompressed_size)
    }
}
