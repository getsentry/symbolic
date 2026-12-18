use pdb2::{DebugInformation, MachineType, PDBInformation};
use symbolic_common::{Arch, CpuFamily, DebugId};

/// Returns the identifier matching the corresponding PE file.
pub fn debug_id(debug_info: &DebugInformation<'_>, pdb_info: &PDBInformation<'_>) -> DebugId {
    // Prefer the age from the debug information stream, as it is more likely to correspond to
    // the executable than the PDB info header. The latter is often bumped independently when
    // the PDB is processed or optimized, which causes it to go out of sync with the original
    // image.
    let age = debug_info.age().unwrap_or(pdb_info.age);
    DebugId::from_parts(pdb_info.guid, age)
}

/// The CPU architecture specified in the debug information stream (DBI).
pub fn arch(debug_info: &DebugInformation<'_>) -> Arch {
    debug_info
        .machine_type()
        .ok()
        .map(arch_from_machine)
        .unwrap_or_default()
}

/// Maps a machine type from a PDB or PE file to its CPU architecture.
pub fn arch_from_machine(machine: MachineType) -> Arch {
    match machine {
        MachineType::X86 => Arch::X86,
        MachineType::Amd64 => Arch::Amd64,
        MachineType::Arm => Arch::Arm,
        MachineType::Arm64 => Arch::Arm64,
        MachineType::PowerPC => Arch::Ppc,
        _ => Arch::Unknown,
    }
}

/// Determines whether a PDB is expected to contain stack unwinding information.
pub fn has_unwind_info(arch: Arch) -> bool {
    // The PDB crate currently loads quite a lot of information from the PDB when accessing the
    // frame table. However, we expect unwind info in every PDB for 32-bit builds, so we can
    // just assume it's there if the architecture matches.
    // TODO: Implement a better way by exposing the extra streams in the PDB crate.
    arch.cpu_family() == CpuFamily::Intel32
}
