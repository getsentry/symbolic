use goblin::error::{Error, Result};
use goblin::mach::{self, MachO, header::Header, load_command::CommandVariant, segment::Section};
use symbolic_common::{Arch, CodeId, DebugId, Uuid};

use crate::ObjectKind;

/// Returns the first UUID specified in the load commands.
pub fn find_uuid(object: &MachO<'_>) -> Option<Uuid> {
    object
        .load_commands
        .iter()
        .find_map(|cmd| match &cmd.command {
            CommandVariant::Uuid(uuid) => Some(Uuid::from_bytes(uuid.uuid)),
            _ => None,
        })
}

/// The UUID load command identifies both the binary and its debug companion.
pub fn debug_id(uuid: Option<Uuid>) -> DebugId {
    uuid.map(DebugId::from_uuid).unwrap_or_default()
}

/// Returns the code identifier for a Mach-O UUID.
pub fn code_id(uuid: Option<Uuid>) -> Option<CodeId> {
    uuid.map(|uuid| CodeId::from_binary(uuid.as_bytes()))
}

/// The CPU architecture of this object, as specified in the Mach header.
pub fn arch(header: &Header) -> Arch {
    use goblin::mach::constants::cputype;

    match (header.cputype(), header.cpusubtype()) {
        (cputype::CPU_TYPE_I386, cputype::CPU_SUBTYPE_I386_ALL) => Arch::X86,
        (cputype::CPU_TYPE_I386, _) => Arch::X86Unknown,
        (cputype::CPU_TYPE_X86_64, cputype::CPU_SUBTYPE_X86_64_ALL) => Arch::Amd64,
        (cputype::CPU_TYPE_X86_64, cputype::CPU_SUBTYPE_X86_64_H) => Arch::Amd64h,
        (cputype::CPU_TYPE_X86_64, _) => Arch::Amd64Unknown,
        (cputype::CPU_TYPE_ARM64, cputype::CPU_SUBTYPE_ARM64_ALL) => Arch::Arm64,
        (cputype::CPU_TYPE_ARM64, cputype::CPU_SUBTYPE_ARM64_V8) => Arch::Arm64V8,
        (cputype::CPU_TYPE_ARM64, cputype::CPU_SUBTYPE_ARM64_E) => Arch::Arm64e,
        (cputype::CPU_TYPE_ARM64, _) => Arch::Arm64Unknown,
        (cputype::CPU_TYPE_ARM64_32, cputype::CPU_SUBTYPE_ARM64_32_ALL) => Arch::Arm64_32,
        (cputype::CPU_TYPE_ARM64_32, cputype::CPU_SUBTYPE_ARM64_32_V8) => Arch::Arm64_32V8,
        (cputype::CPU_TYPE_ARM64_32, _) => Arch::Arm64_32Unknown,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_ALL) => Arch::Arm,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V5TEJ) => Arch::ArmV5,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V6) => Arch::ArmV6,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V6M) => Arch::ArmV6m,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V7) => Arch::ArmV7,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V7F) => Arch::ArmV7f,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V7S) => Arch::ArmV7s,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V7K) => Arch::ArmV7k,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V7M) => Arch::ArmV7m,
        (cputype::CPU_TYPE_ARM, cputype::CPU_SUBTYPE_ARM_V7EM) => Arch::ArmV7em,
        (cputype::CPU_TYPE_ARM, _) => Arch::ArmUnknown,
        (cputype::CPU_TYPE_POWERPC, cputype::CPU_SUBTYPE_POWERPC_ALL) => Arch::Ppc,
        (cputype::CPU_TYPE_POWERPC64, cputype::CPU_SUBTYPE_POWERPC_ALL) => Arch::Ppc64,
        (_, _) => Arch::Unknown,
    }
}

/// The kind of this object, as specified in the Mach header.
pub fn kind(header: &Header) -> ObjectKind {
    match header.filetype {
        goblin::mach::header::MH_OBJECT => ObjectKind::Relocatable,
        goblin::mach::header::MH_EXECUTE => ObjectKind::Executable,
        goblin::mach::header::MH_FVMLIB => ObjectKind::Library,
        goblin::mach::header::MH_CORE => ObjectKind::Dump,
        goblin::mach::header::MH_PRELOAD => ObjectKind::Executable,
        goblin::mach::header::MH_DYLIB => ObjectKind::Library,
        goblin::mach::header::MH_DYLINKER => ObjectKind::Executable,
        goblin::mach::header::MH_BUNDLE => ObjectKind::Library,
        goblin::mach::header::MH_DSYM => ObjectKind::Debug,
        goblin::mach::header::MH_KEXT_BUNDLE => ObjectKind::Library,
        _ => ObjectKind::Other,
    }
}

/// Whether a DWARF debug information section is present.
pub fn has_debug_info(object: &MachO<'_>) -> Result<bool> {
    Ok(find_section(object, "debug_info")?.is_some())
}

/// Whether an unwind section is present.
pub fn has_unwind_info(object: &MachO<'_>) -> Result<bool> {
    for name in ["eh_frame", "debug_frame", "unwind_info"] {
        if find_section(object, name)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Finds a DWARF section and returns its header, Goblin data and full file offset.
/// For wrapped offsets the caller must fetch data from the full object at the corrected offset.
pub fn find_section<'data>(
    object: &MachO<'data>,
    section_name: &str,
) -> Result<Option<(Section, &'data [u8], u64)>> {
    let invalid_offset = || Error::Malformed("invalid Mach-O section offset".into());

    for segment in &object.segments {
        // The overflow checks have been adapted from `object`'s implementation in:
        // <https://github.com/gimli-rs/object/pull/923>.
        //
        // LLVM: <https://github.com/llvm/llvm-project/blob/5dc8ac225fa7965518fb49cce90516b46c745e0f/llvm/lib/Object/MachOObjectFile.cpp#L1992-L2016>
        // object: <https://github.com/gimli-rs/object/blob/400e64fbcb03fddb4b1ae8aef1868976ab999acc/src/read/macho/file.rs#L171-L198>
        let segment_end = segment.fileoff.checked_add(segment.filesize);
        let overflow_end = segment_end.filter(|&end| object.is_64 && end > u64::from(u32::MAX));
        let mut previous_offset = segment.fileoff;

        for section in segment {
            let (header, data) = section?;

            // This check is equivalent to what `object` does in its `file_size` and `file_range`
            // implementation. The zerofill sections only occupy virtual memory.
            let has_file_data = !matches!(
                header.flags & mach::constants::SECTION_TYPE,
                mach::constants::S_ZEROFILL
                    | mach::constants::S_GB_ZEROFILL
                    | mach::constants::S_THREAD_LOCAL_ZEROFILL
            );

            // Mach-O section offsets are only 32 bits, so they can overflow for files larger
            // than 4 GiB. Reconstruct the high bits by relying on sections being ordered by
            // file offset.
            //
            // This follows LLVM and the `object` crate.
            let offset = if let Some(end) = overflow_end.filter(|_| has_file_data) {
                let offset32 = u64::from(header.offset);
                let mut offset = (previous_offset & !u64::from(u32::MAX)) | offset32;
                if offset < previous_offset {
                    offset = offset.checked_add(1 << 32).ok_or_else(invalid_offset)?;
                }
                previous_offset = offset;

                let section_end = offset.checked_add(header.size).ok_or_else(invalid_offset)?;
                if section_end > end {
                    return Err(invalid_offset());
                }

                offset
            } else {
                u64::from(header.offset)
            };

            if let Ok(sec) = header.name()
                && sec.starts_with("__")
                && map_section_name(&sec[2..]) == section_name
            {
                // In some cases, dsymutil leaves sections headers but removes their
                // data from the file. While the addr and size parameters are still
                // set, `header.offset` is 0 in that case. We skip them just like the
                // section was missing to avoid loading invalid data.
                if header.offset == 0 {
                    return Ok(None);
                }

                return Ok(Some((header, data, offset)));
            }
        }
    }

    Ok(None)
}

/// See <https://llvm.org/doxygen/MachOObjectFile_8cpp_source.html#l05341>.
fn map_section_name(name: &str) -> &str {
    match name {
        "debug_str_offs" => "debug_str_offsets",
        _ => name,
    }
}
