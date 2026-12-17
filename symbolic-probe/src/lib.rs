//! Reads the metadata of debug information files without loading them into memory.
//!
//! `symbolic-debuginfo` parses objects from a byte slice, so the whole file has to be in memory.
//! That fails for multi-gigabyte debug files in WebAssembly, where memory is limited to 4 GiB.
//! This crate reads only the parts of a file that hold its metadata, through any
//! [`Read`] + [`Seek`] source. The Sentry CLI uses it through the `@sentry/symbolic/probe` npm
//! export.
//!
//! The metadata matches what `symbolic_debuginfo::Object` reports for the same file.

#![warn(missing_docs)]

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use symbolic_common::{Arch, CodeId, DebugId};

mod pdb;
#[cfg(target_arch = "wasm32")]
mod wasm;

/// An error returned when a file cannot be probed.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    /// Reading from the source failed.
    #[error("failed to read the file")]
    Io(#[from] io::Error),
    /// The file looks like a PDB but its streams are invalid.
    #[error("invalid PDB file")]
    Pdb(#[from] pdb2::Error),
}

/// The metadata of an object in a debug information file.
///
/// Its fields match the methods of the same name on `symbolic_debuginfo::Object`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectInfo {
    /// The container file format, such as `"pdb"`.
    pub file_format: &'static str,
    /// The kind of the object, such as `"dbg"`.
    pub kind: &'static str,
    /// The CPU architecture of the object.
    pub arch: Arch,
    /// The debug information identifier of the object.
    pub debug_id: DebugId,
    /// The code identifier of the object, if the format stores one.
    pub code_id: Option<CodeId>,
    /// Whether the object has a public symbol table.
    pub has_symbols: bool,
    /// Whether the object has debug information.
    pub has_debug_info: bool,
    /// Whether the object has stack unwinding information.
    pub has_unwind_info: bool,
    /// Whether the object embeds source files.
    pub has_sources: bool,
}

/// Reads the metadata of the object in `reader`.
///
/// Returns `None` if the file format is not supported. So far, only PDB is.
pub fn probe<R>(mut reader: R) -> Result<Option<ObjectInfo>, ProbeError>
where
    R: Read + Seek + Send + fmt::Debug,
{
    let mut header = [0; pdb::MAGIC.len()];
    let is_pdb = match reader.read_exact(&mut header) {
        Ok(()) => header == *pdb::MAGIC,
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => false,
        Err(err) => return Err(err.into()),
    };
    if !is_pdb {
        return Ok(None);
    }

    reader.seek(SeekFrom::Start(0))?;
    pdb::probe(reader).map(Some)
}
