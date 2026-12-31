use std::str;
use std::sync::mpsc;
use std::time::Duration;

use symbolic_cfi::{AsciiCfiWriter, CfiCache, CfiErrorKind};
use symbolic_common::ByteView;
use symbolic_debuginfo::Object;
use symbolic_testutils::fixture;

use similar_asserts::assert_eq;

type Error = Box<dyn std::error::Error>;

#[test]
fn load_empty_cfi_cache() -> Result<(), Error> {
    let buffer = ByteView::from_slice(&[]);
    let cache = CfiCache::from_bytes(buffer)?;
    assert_eq!(cache.version(), 1);
    Ok(())
}

#[test]
fn cfi_from_elf() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("linux/crash"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    // NOTE: Breakpad's CFI writer outputs registers in alphabetical order. We
    // write the CFA register first, and then order by register number. Thus,
    // the output is not identical to `cfi_sym_linux`.
    insta::assert_snapshot!("cfi_elf", cfi);

    Ok(())
}

#[test]
fn cfi_from_macho() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("macos/crash"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    // NOTE: Breakpad's CFI writer outputs registers in alphabetical order. We
    // write the CFA register first, and then order by register number. Thus,
    // the output is not identical to `cfi_sym_macos`.
    insta::assert_snapshot!("cfi_macho", cfi);

    Ok(())
}

#[test]
fn cfi_from_sparse_macho_dsym() -> Result<(), Error> {
    let buffer = ByteView::open(fixture(
        "macos/symbolic-1040/symbolic-1040.dSYM/Contents/Resources/DWARF/symbolic-1040",
    ))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    assert!(cfi.contains("STACK CFI INIT 3ef8 58"));

    Ok(())
}

#[test]
fn cfi_from_sym_linux() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("linux/crash.sym"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    insta::assert_snapshot!("cfi_sym_linux", cfi);

    Ok(())
}

#[test]
fn cfi_from_sym_macos() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("macos/crash.sym"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    insta::assert_snapshot!("cfi_sym_macos", cfi);

    Ok(())
}

#[test]
fn cfi_from_sym_windows() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("windows/crash.sym"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    insta::assert_snapshot!("cfi_sym_windows", cfi);

    Ok(())
}

#[test]
fn cfi_from_pdb_windows() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("windows/crash.pdb"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    insta::assert_snapshot!("cfi_pdb_windows", cfi);

    Ok(())
}

#[test]
fn cfi_from_pe_windows() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("windows/CrashWithException.exe"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    insta::assert_snapshot!("cfi_pe_windows", cfi);

    Ok(())
}

#[test]
fn cfi_from_elf_arm64() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("linux/arm64/cfi_test"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    // Verify that .ra: x30 appears in INIT rows
    insta::assert_snapshot!("cfi_elf_arm64", cfi);

    Ok(())
}

#[test]
fn cfi_from_elf_arm64_pac_ret() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("linux/arm64/cfi_pac_ret"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    // Verify that rows after `DW_CFA_AARCH64_negate_ra_state` are not dropped
    insta::assert_snapshot!("cfi_elf_arm64_pac_ret", cfi);

    Ok(())
}

#[test]
fn cfi_from_pe_arm64() -> Result<(), Error> {
    let buffer = ByteView::open(fixture("windows/arm64/test.exe"))?;
    let object = Object::parse(&buffer)?;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;
    // Verify that .ra: x30 appears in INIT rows
    insta::assert_snapshot!("cfi_pe_arm64", cfi);

    Ok(())
}

#[test]
fn cfi_from_pe_unreadable_unwind_info_skips_only_that_function() -> Result<(), Error> {
    // The unwind info of the function at RVA 0x1190 (file offset 0x2008, not shared with any other
    // function) is changed from version 1 to the unsupported version 3.
    const UNWIND_INFO_OFFSET: usize = 0x2008;

    let mut data = std::fs::read(fixture("windows/CrashWithException.exe"))?;
    assert_eq!(data[UNWIND_INFO_OFFSET] & 0x7, 1);
    data[UNWIND_INFO_OFFSET] = (data[UNWIND_INFO_OFFSET] & !0x7) | 3;

    let object = Object::parse(&data)?;
    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;

    // 41 functions in the unpatched file, minus the one with unreadable unwind info.
    assert_eq!(cfi.matches("STACK CFI INIT").count(), 40);
    assert!(!cfi.contains("STACK CFI INIT 1190 "));
    // Functions before and after the unreadable one are still present.
    assert!(cfi.contains("STACK CFI INIT 1170 "));
    assert!(cfi.contains("STACK CFI INIT 11bc "));

    Ok(())
}

#[test]
fn cfi_from_pe_arm64_unreadable_unwind_info_skips_only_that_function() -> Result<(), Error> {
    // The `.pdata` entry of the function at RVA 0x1050 (file offset 0x2ee10) references its xdata
    // record by RVA. Point that RVA outside of every section, so the unwind info cannot be read.
    const PDATA_UNWIND_OFFSET: usize = 0x2ee14;

    let mut data = std::fs::read(fixture("windows/arm64/test.exe"))?;
    assert_eq!(
        data[PDATA_UNWIND_OFFSET..PDATA_UNWIND_OFFSET + 4],
        [0xfc, 0xd5, 0x02, 0x00]
    );
    data[PDATA_UNWIND_OFFSET..PDATA_UNWIND_OFFSET + 4]
        .copy_from_slice(&0xffff_fff8u32.to_le_bytes());

    let object = Object::parse(&data)?;
    let buf: Vec<u8> = AsciiCfiWriter::transform(&object)?;
    let cfi = str::from_utf8(&buf)?;

    // 245 functions in the unpatched file, minus the one with unreadable unwind info.
    assert_eq!(cfi.matches("STACK CFI INIT").count(), 244);
    assert!(!cfi.contains("STACK CFI INIT 1050 "));
    // Functions before and after the unreadable one are still present.
    assert!(cfi.contains("STACK CFI INIT 1000 "));
    assert!(cfi.contains("STACK CFI INIT 10090 "));

    Ok(())
}

#[test]
fn cfi_process_elf_skips_invalid_fde() -> Result<(), Error> {
    // File offset of the first instruction of the FDE for 0x401ec0 in `.eh_frame`.
    const FDE_INSTRUCTIONS_OFFSET: usize = 0x17741;
    // `DW_CFA_restore_state`, invalid without a preceding `DW_CFA_remember_state`.
    const DW_CFA_RESTORE_STATE: u8 = 0x0b;

    let mut data = std::fs::read(fixture("linux/crash"))?;
    let unpatched: Vec<u8> = AsciiCfiWriter::transform(&Object::parse(&data)?)?;
    let unpatched = str::from_utf8(&unpatched)?;

    // `DW_CFA_advance_loc: 3`
    assert_eq!(data[FDE_INSTRUCTIONS_OFFSET], 0x43);
    data[FDE_INSTRUCTIONS_OFFSET] = DW_CFA_RESTORE_STATE;

    let buf: Vec<u8> = AsciiCfiWriter::transform(&Object::parse(&data)?)?;
    let cfi = str::from_utf8(&buf)?;

    // Only the records of the invalid FDE are missing.
    assert!(unpatched.contains("STACK CFI INIT 1ec0 "));
    assert!(!cfi.contains("STACK CFI INIT 1ec0 "));
    assert_eq!(
        cfi.matches("STACK CFI INIT").count(),
        unpatched.matches("STACK CFI INIT").count() - 1
    );
    // FDEs following the invalid one are still present.
    assert!(cfi.contains("STACK CFI INIT 1f00 "));

    Ok(())
}

#[test]
fn cfi_process_pdb_skips_invalid_program_string_ref() -> Result<(), Error> {
    // File offset of `frameFunc` (program `StringRef`) in the first NewFPO `FrameData` record
    // (RVA 0x1000, size 0x114) in `windows/crash.pdb`.
    const FRAME_PROGRAM_REF_OFFSET: usize = 0x7b014;

    let mut data = std::fs::read(fixture("windows/crash.pdb"))?;
    let unpatched: Vec<u8> = AsciiCfiWriter::transform(&Object::parse(&data)?)?;
    let unpatched = str::from_utf8(&unpatched)?;

    assert_eq!(
        data[FRAME_PROGRAM_REF_OFFSET..FRAME_PROGRAM_REF_OFFSET + 4],
        0x1ddcu32.to_le_bytes()
    );
    data[FRAME_PROGRAM_REF_OFFSET..FRAME_PROGRAM_REF_OFFSET + 4]
        .copy_from_slice(&0xffff_ffffu32.to_le_bytes());

    let buf: Vec<u8> = AsciiCfiWriter::transform(&Object::parse(&data)?)?;
    let cfi = str::from_utf8(&buf)?;

    // Only the frame record with the invalid program string reference is missing.
    assert!(unpatched.contains("STACK WIN 4 1000 114 "));
    assert!(!cfi.contains("STACK WIN 4 1000 114 "));
    assert_eq!(
        cfi.matches("STACK WIN").count(),
        unpatched.matches("STACK WIN").count() - 1
    );
    // Subsequent frame records are still present.
    assert!(cfi.contains("STACK WIN 4 100f f5 "));

    Ok(())
}

#[test]
fn cfi_process_pe_self_loop_terminates() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let buffer = ByteView::open(fixture("windows/cfi_chained_loop.exe"))
            .expect("failed to open fixture");
        let object = Object::parse(&buffer).expect("failed to parse PE");

        let mut buf = Vec::new();
        let result = AsciiCfiWriter::new(&mut buf)
            .max_unwind_chain_len(Some(8))
            .process(&object)
            .map_err(|e| e.kind());
        let _ = tx.send(result);
    });

    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(result) => assert_eq!(
            result,
            Err(CfiErrorKind::ExceededUnwindChainLength),
            "should be rejected once the limit is reached"
        ),
        Err(_) => panic!("process_pe did not terminate: loop is unbounded"),
    }
}

#[test]
fn cfi_process_pe_cycle_fails_without_limit() {
    // File offset of the `UNWIND_INFO` of the first function in `.pdata` (RVA 0x1010).
    const UNWIND_INFO_OFFSET: usize = 0x1fc8;
    // Three entries that chain 0 -> 1 -> 2 -> 1, so that the cycle does not include the
    // function's own unwind info. Each one also pushes a register, so output grows while
    // the chain is followed.
    const UNWIND_INFO_RVA: u32 = 0x39c8;

    let mut data = std::fs::read(fixture("windows/CrashWithException.exe")).unwrap();
    assert_eq!(data[UNWIND_INFO_OFFSET], 0x01);

    for (index, next) in [1u32, 2, 1].into_iter().enumerate() {
        let offset = UNWIND_INFO_OFFSET + index * 20;
        // Version 1 with `UNW_FLAG_CHAININFO`, two codes: `PUSH_NONVOL rbx` and padding.
        data[offset..offset + 8].copy_from_slice(&[0x21, 0, 1, 0, 0, 0x30, 0, 0]);
        let chained = [0x1010, 0x1065, UNWIND_INFO_RVA + next * 20];
        for (field, value) in chained.into_iter().enumerate() {
            let start = offset + 8 + field * 4;
            data[start..start + 4].copy_from_slice(&value.to_le_bytes());
        }
    }

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let object = Object::parse(&data).expect("failed to parse PE");
        let result = CfiCache::from_object(&object)
            .map(|_| ())
            .map_err(|e| e.kind());
        let _ = tx.send(result);
    });

    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Err(CfiErrorKind::ExceededUnwindChainLength))
    );
}

#[test]
fn cfi_process_pe_self_loop_fails_without_limit() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let buffer = ByteView::open(fixture("windows/cfi_chained_loop.exe"))
            .expect("failed to open fixture");
        let object = Object::parse(&buffer).expect("failed to parse PE");
        let result = CfiCache::from_object(&object)
            .map(|_| ())
            .map_err(|e| e.kind());
        let _ = tx.send(result);
    });

    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Err(CfiErrorKind::ExceededUnwindChainLength))
    );
}

#[test]
fn test_second_level_page_duplicates() {
    use std::error::Error;
    let data = std::fs::read("tests/fixtures/mal.bin").unwrap();

    let obj = Object::parse(&data).unwrap();

    let err = CfiCache::from_object(&obj).err().unwrap();
    let inner = err.source().unwrap();
    assert_eq!(inner.to_string(), "invalid MachO file");
}

#[test]
fn test_missing_second_page() {
    let view = std::fs::read("tests/fixtures/second_page.macho").unwrap();

    let object = Object::parse(&view).unwrap();

    let _ = CfiCache::from_object(&object).unwrap();
}
