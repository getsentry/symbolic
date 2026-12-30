use pdb_addr2line::pdb::{self, register as codeview};
use symbolic_common::{CpuFamily, register as symbolic};

/// Decodes an `S_FRAMEPROC` base as a physical register.
pub fn frame_base(cpu: CpuFamily, encoded: u8) -> Option<symbolic::Register> {
    use symbolic::{Amd64Register, Arm32Register, Arm64Register, Intel32Register};

    Some(match (cpu, encoded) {
        // VFRAME register is currently not supported. This will require an extension to
        // `VariableLocation` similar to what we have for CFA. For now we just return `None` here.
        (CpuFamily::Intel32, 1) => return None,
        (CpuFamily::Intel32, 2) => Intel32Register::Ebp.into(),
        (CpuFamily::Intel32, 3) => Intel32Register::Ebx.into(),
        (CpuFamily::Amd64, 1) => Amd64Register::Rsp.into(),
        (CpuFamily::Amd64, 2) => Amd64Register::Rbp.into(),
        (CpuFamily::Amd64, 3) => Amd64Register::R13.into(),
        (CpuFamily::Arm32, 1) => Arm32Register::R13.into(),
        (CpuFamily::Arm32, 2) => Arm32Register::R7.into(),
        (CpuFamily::Arm64, 1) => Arm64Register::Sp.into(),
        (CpuFamily::Arm64, 2) => Arm64Register::X29.into(),
        (CpuFamily::Arm64, 3) => Arm64Register::X27.into(),
        _ => return None,
    })
}

/// Translates a CodeView register number using the CPU family's register set.
///
/// CodeView has separate numbers for the narrower views of a general purpose register, such as
/// `EAX`, `AX` and `AL` for `RAX`. Views that start at bit 0 translate to the full register, as in
/// DWARF, where the width comes from the type of the variable. `AH`, `BH`, `CH` and `DH` start at
/// bit 8 and have no translation.
pub fn to_symbolic(cpu: CpuFamily, register: pdb::Register) -> Option<symbolic::Register> {
    match cpu {
        CpuFamily::Intel32 => intel32(register.0.try_into().ok()?).map(Into::into),
        CpuFamily::Amd64 => amd64(register.0.try_into().ok()?).map(Into::into),
        CpuFamily::Arm32 => arm32(register.0.try_into().ok()?).map(Into::into),
        CpuFamily::Arm64 | CpuFamily::Arm64_32 => {
            arm64(register.0.try_into().ok()?).map(Into::into)
        }
        _ => None,
    }
}

fn intel32(register: codeview::X86Register) -> Option<symbolic::Intel32Register> {
    use codeview::X86Register as Cv;
    use symbolic::Intel32Register as Reg;

    Some(match register {
        Cv::EAX | Cv::AX | Cv::AL => Reg::Eax,
        Cv::ECX | Cv::CX | Cv::CL => Reg::Ecx,
        Cv::EDX | Cv::DX | Cv::DL => Reg::Edx,
        Cv::EBX | Cv::BX | Cv::BL => Reg::Ebx,
        Cv::ESP | Cv::SP => Reg::Esp,
        Cv::EBP | Cv::BP => Reg::Ebp,
        Cv::ESI | Cv::SI => Reg::Esi,
        Cv::EDI | Cv::DI => Reg::Edi,
        Cv::EIP => Reg::Eip,
        Cv::EFLAGS => Reg::Eflags,
        Cv::ST0 => Reg::St0,
        Cv::ST1 => Reg::St1,
        Cv::ST2 => Reg::St2,
        Cv::ST3 => Reg::St3,
        Cv::ST4 => Reg::St4,
        Cv::ST5 => Reg::St5,
        Cv::ST6 => Reg::St6,
        Cv::ST7 => Reg::St7,
        Cv::XMM0 => Reg::Xmm0,
        Cv::XMM1 => Reg::Xmm1,
        Cv::XMM2 => Reg::Xmm2,
        Cv::XMM3 => Reg::Xmm3,
        Cv::XMM4 => Reg::Xmm4,
        Cv::XMM5 => Reg::Xmm5,
        Cv::XMM6 => Reg::Xmm6,
        Cv::XMM7 => Reg::Xmm7,
        Cv::MM0 => Reg::Mm0,
        Cv::MM1 => Reg::Mm1,
        Cv::MM2 => Reg::Mm2,
        Cv::MM3 => Reg::Mm3,
        Cv::MM4 => Reg::Mm4,
        Cv::MM5 => Reg::Mm5,
        Cv::MM6 => Reg::Mm6,
        Cv::MM7 => Reg::Mm7,
        Cv::MXCSR => Reg::Mxcsr,
        Cv::ES => Reg::Es,
        Cv::CS => Reg::Cs,
        Cv::SS => Reg::Ss,
        Cv::DS => Reg::Ds,
        Cv::FS => Reg::Fs,
        Cv::GS => Reg::Gs,
        Cv::TR => Reg::Tr,
        Cv::LDTR => Reg::Ldtr,
        _ => return None,
    })
}

fn amd64(register: codeview::AMD64Register) -> Option<symbolic::Amd64Register> {
    use codeview::AMD64Register as Cv;
    use symbolic::Amd64Register as Reg;

    Some(match register {
        Cv::RAX | Cv::EAX | Cv::AX | Cv::AL => Reg::Rax,
        Cv::RDX | Cv::EDX | Cv::DX | Cv::DL => Reg::Rdx,
        Cv::RCX | Cv::ECX | Cv::CX | Cv::CL => Reg::Rcx,
        Cv::RBX | Cv::EBX | Cv::BX | Cv::BL => Reg::Rbx,
        Cv::RSI | Cv::ESI | Cv::SI | Cv::SIL => Reg::Rsi,
        Cv::RDI | Cv::EDI | Cv::DI | Cv::DIL => Reg::Rdi,
        Cv::RBP | Cv::EBP | Cv::BP | Cv::BPL => Reg::Rbp,
        Cv::RSP | Cv::ESP | Cv::SP | Cv::SPL => Reg::Rsp,
        Cv::R8 | Cv::R8D | Cv::R8W | Cv::R8B => Reg::R8,
        Cv::R9 | Cv::R9D | Cv::R9W | Cv::R9B => Reg::R9,
        Cv::R10 | Cv::R10D | Cv::R10W | Cv::R10B => Reg::R10,
        Cv::R11 | Cv::R11D | Cv::R11W | Cv::R11B => Reg::R11,
        Cv::R12 | Cv::R12D | Cv::R12W | Cv::R12B => Reg::R12,
        Cv::R13 | Cv::R13D | Cv::R13W | Cv::R13B => Reg::R13,
        Cv::R14 | Cv::R14D | Cv::R14W | Cv::R14B => Reg::R14,
        Cv::R15 | Cv::R15D | Cv::R15W | Cv::R15B => Reg::R15,
        Cv::RIP => Reg::Rip,
        Cv::XMM0 => Reg::Xmm0,
        Cv::XMM1 => Reg::Xmm1,
        Cv::XMM2 => Reg::Xmm2,
        Cv::XMM3 => Reg::Xmm3,
        Cv::XMM4 => Reg::Xmm4,
        Cv::XMM5 => Reg::Xmm5,
        Cv::XMM6 => Reg::Xmm6,
        Cv::XMM7 => Reg::Xmm7,
        Cv::XMM8 => Reg::Xmm8,
        Cv::XMM9 => Reg::Xmm9,
        Cv::XMM10 => Reg::Xmm10,
        Cv::XMM11 => Reg::Xmm11,
        Cv::XMM12 => Reg::Xmm12,
        Cv::XMM13 => Reg::Xmm13,
        Cv::XMM14 => Reg::Xmm14,
        Cv::XMM15 => Reg::Xmm15,
        Cv::ST0 => Reg::St0,
        Cv::ST1 => Reg::St1,
        Cv::ST2 => Reg::St2,
        Cv::ST3 => Reg::St3,
        Cv::ST4 => Reg::St4,
        Cv::ST5 => Reg::St5,
        Cv::ST6 => Reg::St6,
        Cv::ST7 => Reg::St7,
        Cv::MM0 => Reg::Mm0,
        Cv::MM1 => Reg::Mm1,
        Cv::MM2 => Reg::Mm2,
        Cv::MM3 => Reg::Mm3,
        Cv::MM4 => Reg::Mm4,
        Cv::MM5 => Reg::Mm5,
        Cv::MM6 => Reg::Mm6,
        Cv::MM7 => Reg::Mm7,
        Cv::EFLAGS => Reg::Rflags,
        Cv::ES => Reg::Es,
        Cv::CS => Reg::Cs,
        Cv::SS => Reg::Ss,
        Cv::DS => Reg::Ds,
        Cv::FS => Reg::Fs,
        Cv::GS => Reg::Gs,
        Cv::TR => Reg::Tr,
        Cv::LDTR => Reg::Ldtr,
        Cv::MXCSR => Reg::Mxcsr,
        Cv::CTRL => Reg::Fcw,
        Cv::STAT => Reg::Fsw,
        _ => return None,
    })
}

fn arm32(register: codeview::ARMRegister) -> Option<symbolic::Arm32Register> {
    use codeview::ARMRegister as Cv;
    use symbolic::Arm32Register as Reg;

    Some(match register {
        Cv::R0 => Reg::R0,
        Cv::R1 => Reg::R1,
        Cv::R2 => Reg::R2,
        Cv::R3 => Reg::R3,
        Cv::R4 => Reg::R4,
        Cv::R5 => Reg::R5,
        Cv::R6 => Reg::R6,
        Cv::R7 => Reg::R7,
        Cv::R8 => Reg::R8,
        Cv::R9 => Reg::R9,
        Cv::R10 => Reg::R10,
        Cv::R11 => Reg::R11,
        Cv::R12 => Reg::R12,
        Cv::SP => Reg::R13,
        Cv::LR => Reg::R14,
        Cv::PC => Reg::R15,
        Cv::FS0 => Reg::S0,
        Cv::FS1 => Reg::S1,
        Cv::FS2 => Reg::S2,
        Cv::FS3 => Reg::S3,
        Cv::FS4 => Reg::S4,
        Cv::FS5 => Reg::S5,
        Cv::FS6 => Reg::S6,
        Cv::FS7 => Reg::S7,
        Cv::FS8 => Reg::S8,
        Cv::FS9 => Reg::S9,
        Cv::FS10 => Reg::S10,
        Cv::FS11 => Reg::S11,
        Cv::FS12 => Reg::S12,
        Cv::FS13 => Reg::S13,
        Cv::FS14 => Reg::S14,
        Cv::FS15 => Reg::S15,
        Cv::FS16 => Reg::S16,
        Cv::FS17 => Reg::S17,
        Cv::FS18 => Reg::S18,
        Cv::FS19 => Reg::S19,
        Cv::FS20 => Reg::S20,
        Cv::FS21 => Reg::S21,
        Cv::FS22 => Reg::S22,
        Cv::FS23 => Reg::S23,
        Cv::FS24 => Reg::S24,
        Cv::FS25 => Reg::S25,
        Cv::FS26 => Reg::S26,
        Cv::FS27 => Reg::S27,
        Cv::FS28 => Reg::S28,
        Cv::FS29 => Reg::S29,
        Cv::FS30 => Reg::S30,
        Cv::FS31 => Reg::S31,
        Cv::WCGR0 => Reg::Wcgr0,
        Cv::WCGR1 => Reg::Wcgr1,
        Cv::WCGR2 => Reg::Wcgr2,
        Cv::WCGR3 => Reg::Wcgr3,
        Cv::WR0 => Reg::Wr0,
        Cv::WR1 => Reg::Wr1,
        Cv::WR2 => Reg::Wr2,
        Cv::WR3 => Reg::Wr3,
        Cv::WR4 => Reg::Wr4,
        Cv::WR5 => Reg::Wr5,
        Cv::WR6 => Reg::Wr6,
        Cv::WR7 => Reg::Wr7,
        Cv::WR8 => Reg::Wr8,
        Cv::WR9 => Reg::Wr9,
        Cv::WR10 => Reg::Wr10,
        Cv::WR11 => Reg::Wr11,
        Cv::WR12 => Reg::Wr12,
        Cv::WR13 => Reg::Wr13,
        Cv::WR14 => Reg::Wr14,
        Cv::WR15 => Reg::Wr15,
        Cv::WCID => Reg::Wc0,
        Cv::WCON => Reg::Wc1,
        Cv::WCSSF => Reg::Wc2,
        Cv::WCASF => Reg::Wc3,
        Cv::WC4 => Reg::Wc4,
        Cv::WC5 => Reg::Wc5,
        Cv::WC6 => Reg::Wc6,
        Cv::WC7 => Reg::Wc7,
        Cv::ND0 => Reg::D0,
        Cv::ND1 => Reg::D1,
        Cv::ND2 => Reg::D2,
        Cv::ND3 => Reg::D3,
        Cv::ND4 => Reg::D4,
        Cv::ND5 => Reg::D5,
        Cv::ND6 => Reg::D6,
        Cv::ND7 => Reg::D7,
        Cv::ND8 => Reg::D8,
        Cv::ND9 => Reg::D9,
        Cv::ND10 => Reg::D10,
        Cv::ND11 => Reg::D11,
        Cv::ND12 => Reg::D12,
        Cv::ND13 => Reg::D13,
        Cv::ND14 => Reg::D14,
        Cv::ND15 => Reg::D15,
        Cv::ND16 => Reg::D16,
        Cv::ND17 => Reg::D17,
        Cv::ND18 => Reg::D18,
        Cv::ND19 => Reg::D19,
        Cv::ND20 => Reg::D20,
        Cv::ND21 => Reg::D21,
        Cv::ND22 => Reg::D22,
        Cv::ND23 => Reg::D23,
        Cv::ND24 => Reg::D24,
        Cv::ND25 => Reg::D25,
        Cv::ND26 => Reg::D26,
        Cv::ND27 => Reg::D27,
        Cv::ND28 => Reg::D28,
        Cv::ND29 => Reg::D29,
        Cv::ND30 => Reg::D30,
        Cv::ND31 => Reg::D31,
        _ => return None,
    })
}

fn arm64(register: codeview::ARM64Register) -> Option<symbolic::Arm64Register> {
    use codeview::ARM64Register as Cv;
    use symbolic::Arm64Register as Reg;

    Some(match register {
        Cv::X0 | Cv::W0 => Reg::X0,
        Cv::X1 | Cv::W1 => Reg::X1,
        Cv::X2 | Cv::W2 => Reg::X2,
        Cv::X3 | Cv::W3 => Reg::X3,
        Cv::X4 | Cv::W4 => Reg::X4,
        Cv::X5 | Cv::W5 => Reg::X5,
        Cv::X6 | Cv::W6 => Reg::X6,
        Cv::X7 | Cv::W7 => Reg::X7,
        Cv::X8 | Cv::W8 => Reg::X8,
        Cv::X9 | Cv::W9 => Reg::X9,
        Cv::X10 | Cv::W10 => Reg::X10,
        Cv::X11 | Cv::W11 => Reg::X11,
        Cv::X12 | Cv::W12 => Reg::X12,
        Cv::X13 | Cv::W13 => Reg::X13,
        Cv::X14 | Cv::W14 => Reg::X14,
        Cv::X15 | Cv::W15 => Reg::X15,
        Cv::IP0 | Cv::W16 => Reg::X16,
        Cv::IP1 | Cv::W17 => Reg::X17,
        Cv::X18 | Cv::W18 => Reg::X18,
        Cv::X19 | Cv::W19 => Reg::X19,
        Cv::X20 | Cv::W20 => Reg::X20,
        Cv::X21 | Cv::W21 => Reg::X21,
        Cv::X22 | Cv::W22 => Reg::X22,
        Cv::X23 | Cv::W23 => Reg::X23,
        Cv::X24 | Cv::W24 => Reg::X24,
        Cv::X25 | Cv::W25 => Reg::X25,
        Cv::X26 | Cv::W26 => Reg::X26,
        Cv::X27 | Cv::W27 => Reg::X27,
        Cv::X28 | Cv::W28 => Reg::X28,
        Cv::FP | Cv::W29 => Reg::X29,
        Cv::LR | Cv::W30 => Reg::X30,
        Cv::SP => Reg::Sp,
        Cv::Q0 => Reg::V0,
        Cv::Q1 => Reg::V1,
        Cv::Q2 => Reg::V2,
        Cv::Q3 => Reg::V3,
        Cv::Q4 => Reg::V4,
        Cv::Q5 => Reg::V5,
        Cv::Q6 => Reg::V6,
        Cv::Q7 => Reg::V7,
        Cv::Q8 => Reg::V8,
        Cv::Q9 => Reg::V9,
        Cv::Q10 => Reg::V10,
        Cv::Q11 => Reg::V11,
        Cv::Q12 => Reg::V12,
        Cv::Q13 => Reg::V13,
        Cv::Q14 => Reg::V14,
        Cv::Q15 => Reg::V15,
        Cv::Q16 => Reg::V16,
        Cv::Q17 => Reg::V17,
        Cv::Q18 => Reg::V18,
        Cv::Q19 => Reg::V19,
        Cv::Q20 => Reg::V20,
        Cv::Q21 => Reg::V21,
        Cv::Q22 => Reg::V22,
        Cv::Q23 => Reg::V23,
        Cv::Q24 => Reg::V24,
        Cv::Q25 => Reg::V25,
        Cv::Q26 => Reg::V26,
        Cv::Q27 => Reg::V27,
        Cv::Q28 => Reg::V28,
        Cv::Q29 => Reg::V29,
        Cv::Q30 => Reg::V30,
        Cv::Q31 => Reg::V31,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use codeview::{AMD64Register, ARM64Register, X86Register};
    use symbolic::{Amd64Register, Arm64Register, Intel32Register};

    fn amd64(register: AMD64Register) -> Option<symbolic::Register> {
        to_symbolic(CpuFamily::Amd64, pdb::Register(register as u16))
    }

    fn intel32(register: X86Register) -> Option<symbolic::Register> {
        to_symbolic(CpuFamily::Intel32, pdb::Register(register as u16))
    }

    fn arm64(register: ARM64Register) -> Option<symbolic::Register> {
        to_symbolic(CpuFamily::Arm64, pdb::Register(register as u16))
    }

    #[test]
    fn test_sub_register_amd64() {
        use AMD64Register as Cv;

        for register in [Cv::RAX, Cv::EAX, Cv::AX, Cv::AL] {
            assert_eq!(amd64(register), Some(Amd64Register::Rax.into()));
        }
        for register in [Cv::RSI, Cv::ESI, Cv::SI, Cv::SIL] {
            assert_eq!(amd64(register), Some(Amd64Register::Rsi.into()));
        }
        for register in [Cv::R8, Cv::R8D, Cv::R8W, Cv::R8B] {
            assert_eq!(amd64(register), Some(Amd64Register::R8.into()));
        }
    }

    #[test]
    fn test_sub_register_intel32() {
        use X86Register as Cv;

        for register in [Cv::EAX, Cv::AX, Cv::AL] {
            assert_eq!(intel32(register), Some(Intel32Register::Eax.into()));
        }
        for register in [Cv::EDI, Cv::DI] {
            assert_eq!(intel32(register), Some(Intel32Register::Edi.into()));
        }
    }

    #[test]
    fn test_sub_register_arm64() {
        use ARM64Register as Cv;

        for (register, expected) in [
            (Cv::W0, Arm64Register::X0),
            (Cv::W16, Arm64Register::X16),
            (Cv::W29, Arm64Register::X29),
            (Cv::W30, Arm64Register::X30),
        ] {
            assert_eq!(arm64(register), Some(expected.into()));
        }
    }

    /// `AH`, `BH`, `CH` and `DH` do not start at bit 0, and a plain register cannot express that.
    #[test]
    fn test_high_byte_register() {
        use {AMD64Register as Amd64, X86Register as X86};

        for register in [Amd64::AH, Amd64::BH, Amd64::CH, Amd64::DH] {
            assert_eq!(amd64(register), None);
        }
        for register in [X86::AH, X86::BH, X86::CH, X86::DH] {
            assert_eq!(intel32(register), None);
        }
    }
}
