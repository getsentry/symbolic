use std::sync::OnceLock;
use std::{fmt, io};

use pdb2::{PDB, Source, SourceSlice, SourceView};
use send_wrapper::SendWrapper;
use symbolic_common::{Arch, CodeId, DebugId};
use symbolic_debuginfo_common::pdb;

use crate::{ObjectKind, ReadAt};

pub struct PdbObject<R> {
    reader: R,
    metadata: OnceLock<Option<Metadata>>,
}

impl<R: ReadAt> PdbObject<R> {
    pub fn parse(reader: R) -> Self {
        Self {
            reader,
            metadata: OnceLock::new(),
        }
    }

    pub fn debug_id(&self) -> io::Result<DebugId> {
        Ok(self.metadata()?.debug_id)
    }

    pub fn code_id(&self) -> Option<CodeId> {
        None
    }

    pub fn arch(&self) -> io::Result<Arch> {
        Ok(self.metadata()?.arch)
    }

    pub fn kind(&self) -> ObjectKind {
        ObjectKind::Debug
    }

    pub fn has_symbols(&self) -> bool {
        true
    }

    pub fn has_debug_info(&self) -> bool {
        true
    }

    pub fn has_unwind_info(&self) -> io::Result<bool> {
        Ok(pdb::has_unwind_info(self.arch()?))
    }

    pub fn has_sources(&self) -> bool {
        false
    }

    fn metadata(&self) -> io::Result<&Metadata> {
        self.metadata
            .get_or_init(|| Metadata::parse(&self.reader).ok())
            .as_ref()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "failed to load PDB metadata")
            })
    }
}

/// Only retain the metadata. Both streams can be discarded after one pass.
struct Metadata {
    debug_id: DebugId,
    arch: Arch,
}

impl Metadata {
    fn parse(reader: &impl ReadAt) -> pdb2::Result<Self> {
        let mut pdb = PDB::open(PdbSource(SendWrapper::new(reader)))?;
        let dbi = pdb.debug_information()?;
        let pdbi = pdb.pdb_information()?;
        Ok(Self {
            debug_id: pdb::debug_id(&dbi, &pdbi),
            arch: pdb::arch(&dbi),
        })
    }
}

struct PdbSource<'a, R>(SendWrapper<&'a R>);

impl<R> fmt::Debug for PdbSource<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PdbSource").finish_non_exhaustive()
    }
}

impl<'s, R: ReadAt> Source<'s> for PdbSource<'_, R> {
    fn view(
        &mut self,
        slices: &[SourceSlice],
    ) -> io::Result<Box<dyn SourceView<'s> + Send + Sync>> {
        let size = slices
            .iter()
            .try_fold(0usize, |size, slice| size.checked_add(slice.size))
            .ok_or(io::ErrorKind::InvalidData)?;

        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size)?;
        bytes.resize(size, 0);
        let mut remaining = bytes.as_mut_slice();
        for slice in slices {
            let buf = remaining
                .split_off_mut(..slice.size)
                .ok_or(io::ErrorKind::InvalidData)?;
            self.0.read_exact_at(slice.offset, buf)?;
        }

        Ok(Box::new(View(bytes)))
    }
}

#[derive(Debug)]
struct View(Vec<u8>);

impl SourceView<'_> for View {
    fn as_slice(&self) -> &[u8] {
        &self.0
    }
}
