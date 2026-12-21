use std::{fmt, io};

use crate::macho::{MachArchive, MachObjectIterator};
use crate::{FileFormat, ObjectDescriptor, ReadAt, utils};

enum ArchiveInner<R> {
    MachO(MachArchive<R>),
    Single(FileFormat),
}

/// A generic archive that can contain one or more object files.
///
/// Mach objects can either be single object files or so-called _fat_ files that contain
/// one object per architecture.
pub struct Archive<R>(ArchiveInner<R>);

impl Archive<()> {
    /// Tries to infer the object archive type from the start of the given buffer.
    pub fn peek(data: &[u8]) -> FileFormat {
        symbolic_debuginfo_common::peek_archive(data)
    }
}

impl<R: ReadAt> Archive<R> {
    /// Tries to parse a generic archive from the given reader.
    ///
    /// Reads only the file prefix. [`Self::objects`] reads directory entries on demand.
    pub fn parse(reader: R) -> io::Result<Self> {
        let prefix = utils::parse_prefix(&reader)?;
        let inner = match Archive::peek(&prefix) {
            FileFormat::MachO => ArchiveInner::MachO(MachArchive::parse(reader, &prefix)?),
            format @ (FileFormat::Elf | FileFormat::Pdb) => ArchiveInner::Single(format),
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        Ok(Self(inner))
    }

    /// The container format of this file.
    pub fn file_format(&self) -> FileFormat {
        match self.0 {
            ArchiveInner::MachO(_) => FileFormat::MachO,
            ArchiveInner::Single(format) => format,
        }
    }

    /// Returns the number of objects in this archive.
    pub fn object_count(&self) -> usize {
        self.objects().len()
    }

    /// Returns descriptors for all objects contained in this archive.
    ///
    /// Descriptors are in archive order. A child range may overlap its parent.
    /// Each directory entry is read when requested. Iteration can continue after
    /// a read error. The declared payload ranges are not checked against the input.
    pub fn objects(&self) -> ObjectIterator<'_, R> {
        ObjectIterator(match &self.0 {
            ArchiveInner::MachO(archive) => ObjectIteratorInner::MachO(archive.objects()),
            ArchiveInner::Single(format) => {
                ObjectIteratorInner::Single(std::iter::once(ObjectDescriptor {
                    format: *format,
                    offset: 0,
                    size: None,
                    compression: None,
                }))
            }
        })
    }
}

impl<R: ReadAt> fmt::Debug for Archive<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Archive")
            .field("format", &self.file_format())
            .field("object_count", &self.object_count())
            .finish()
    }
}

enum ObjectIteratorInner<'a, R> {
    MachO(MachObjectIterator<'a, R>),
    Single(std::iter::Once<ObjectDescriptor>),
}

/// A lazy iterator over the object descriptors in an [`Archive`].
pub struct ObjectIterator<'a, R>(ObjectIteratorInner<'a, R>);

impl<R: ReadAt> Iterator for ObjectIterator<'_, R> {
    type Item = io::Result<ObjectDescriptor>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            ObjectIteratorInner::MachO(iter) => iter.next(),
            ObjectIteratorInner::Single(iter) => iter.next().map(Ok),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            ObjectIteratorInner::MachO(iter) => iter.size_hint(),
            ObjectIteratorInner::Single(iter) => iter.size_hint(),
        }
    }
}

impl<R: ReadAt> ExactSizeIterator for ObjectIterator<'_, R> {}
impl<R: ReadAt> std::iter::FusedIterator for ObjectIterator<'_, R> {}
