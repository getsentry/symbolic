//! Lightweight inspection of debug files.
//!
//! This is a much more lightweight way of accessing metadata of debug files than `symbolic-debuginfo`,
//! but exposes a much more limited API.
#![warn(missing_docs)]

mod archive;
mod elf;
mod macho;
mod object;
mod pdb;
mod reader;
mod utils;

pub use archive::{Archive, ObjectIterator};
pub use object::Object;
pub use reader::ReadAt;
pub use symbolic_debuginfo_common::{FileFormat, ObjectKind};

/// Location of an object in the original input to [`Archive::parse`].
#[derive(Clone, Copy, Debug)]
pub struct ObjectDescriptor {
    format: FileFormat,
    offset: u64,
    size: Option<u64>,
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
    ///
    /// `None` means the payload extends from [`Self::offset`] to the end of the input.
    pub fn size(&self) -> Option<u64> {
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
