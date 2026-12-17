use std::fmt;
use std::io::{Read, Seek};

use pdb2::{MachineType, PDB};
use symbolic_common::{Arch, CpuFamily, DebugId, Uuid};

use crate::{ObjectInfo, ProbeError};

pub const MAGIC: &[u8; 32] = b"Microsoft C/C++ MSF 7.00\r\n\x1a\x44\x53\x00\x00\x00";

/// Reads the PDB information stream and the debug information stream (DBI). The other streams,
/// which hold the bulk of a PDB, are never read.
pub fn probe<R>(reader: R) -> Result<ObjectInfo, ProbeError>
where
    R: Read + Seek + Send + fmt::Debug,
{
    let mut pdb = PDB::open(reader)?;
    let dbi = pdb.debug_information()?;
    let pdbi = pdb.pdb_information()?;

    // Prefer the age from the DBI stream, as symbolic-debuginfo does. The age in the PDB info
    // stream is often bumped when the PDB is processed, which takes it out of sync with the image.
    let age = dbi.age().unwrap_or(pdbi.age);
    let debug_id = match Uuid::from_slice(&pdbi.guid.as_bytes()[..]) {
        Ok(uuid) => DebugId::from_parts(uuid, age),
        Err(_) => DebugId::default(),
    };

    let arch = match dbi.machine_type() {
        Ok(MachineType::X86) => Arch::X86,
        Ok(MachineType::Amd64) => Arch::Amd64,
        Ok(MachineType::Arm) => Arch::Arm,
        Ok(MachineType::Arm64) => Arch::Arm64,
        Ok(MachineType::PowerPC) => Arch::Ppc,
        _ => Arch::Unknown,
    };

    Ok(ObjectInfo {
        file_format: "pdb",
        kind: "dbg",
        arch,
        debug_id,
        code_id: None,
        has_symbols: true,
        has_debug_info: true,
        // symbolic-debuginfo assumes that x86 PDBs carry frame data, and that unwind info for
        // other architectures lives in the executable.
        has_unwind_info: arch.cpu_family() == CpuFamily::Intel32,
        has_sources: false,
    })
}
