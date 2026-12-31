//! MSVC C++ Demangling Tests
//! We use msvc_demangler under the hood which runs its own test suite.
//! Tests here make it easier to detect regressions.

#![cfg(feature = "msvc")]

#[macro_use]
mod utils;

use symbolic_common::Language;
use symbolic_demangle::DemangleOptions;

#[test]
fn test_msvc_demangle_without_args() {
    assert_demangle!(Language::Cpp, DemangleOptions::name_only(), {
        // These symbols were extracted from electron.exe.pdb
        // https://github.com/electron/electron/releases/download/v2.0.11/electron-v2.0.11-win32-x64-pdb.zip
        "??3@YAXPEAX@Z" => "operator delete",
        "?LoadV8Snapshot@V8Initializer@gin@@SAXXZ" => "gin::V8Initializer::LoadV8Snapshot",
        "??9@YA_NAEBVGURL@@0@Z" => "operator!=",
        "??_GAtomSandboxedRenderFrameObserver@?A0x77c58568@atom@@UEAAPEAXI@Z" => "atom::`anonymous namespace'::AtomSandboxedRenderFrameObserver::`scalar deleting destructor'",
    })
}

#[test]
fn test_msvc_demangle_full() {
    assert_demangle!(Language::Cpp, DemangleOptions::name_only().parameters(true), {
        // These symbols were extracted from electron.exe.pdb
        // https://github.com/electron/electron/releases/download/v2.0.11/electron-v2.0.11-win32-x64-pdb.zip
        "??3@YAXPEAX@Z" => "operator delete(void*)",
        "?LoadV8Snapshot@V8Initializer@gin@@SAXXZ" => "gin::V8Initializer::LoadV8Snapshot(void)",
        "??9@YA_NAEBVGURL@@0@Z" => "operator!=(GURL const&, GURL const&)",
        "??_GAtomSandboxedRenderFrameObserver@?A0x77c58568@atom@@UEAAPEAXI@Z" => "atom::`anonymous namespace'::AtomSandboxedRenderFrameObserver::`scalar deleting destructor'(unsigned int)",
    })
}

// NOTE: msvc_demangler cannot demangle without qualifiers and argument lists yet.

#[test]
fn test_msvc_demangle_exponential_type_backrefs() {
    use symbolic_demangle::Demangle;

    let mut params = String::from("P6AXH@Z");
    for lvl in 0..9u8 {
        params.push_str("P6AX");
        for _ in 0..10 {
            params.push((b'0' + lvl) as char);
        }
        params.push_str("@Z");
    }

    let fn_sym = format!("?f@@YAX{params}@Z");
    let tpl_sym = format!("?f@?$T@{params}@@YAXXZ");

    for sym in [&fn_sym, &tpl_sym] {
        let name = symbolic_common::Name::new(
            sym.as_str(),
            symbolic_common::NameMangling::Mangled,
            Language::Cpp,
        );
        assert_eq!(name.demangle(DemangleOptions::complete()), None);
        assert_eq!(name.demangle(DemangleOptions::name_only()), None);
        assert_eq!(symbolic_demangle::demangle(sym).as_ref(), sym.as_str());
    }
}

#[test]
fn test_msvc_demangle_output_too_large() {
    use symbolic_demangle::Demangle;

    let sym = format!("?{}@{}@YAXXZ", "A".repeat(500), "0".repeat(20));
    let name = symbolic_common::Name::new(
        sym.as_str(),
        symbolic_common::NameMangling::Mangled,
        Language::Cpp,
    );
    assert_eq!(name.demangle(DemangleOptions::complete()), None);
    assert_eq!(name.demangle(DemangleOptions::name_only()), None);
    assert_eq!(symbolic_demangle::demangle(&sym).as_ref(), sym.as_str());
}

#[test]
fn test_msvc_demangle_large_anon_namespace_backrefs() {
    use symbolic_demangle::Demangle;

    let sym = format!("?f@?A0x{}@{}@YAXXZ", "a".repeat(8000), "1".repeat(80));
    let name = symbolic_common::Name::new(
        sym.as_str(),
        symbolic_common::NameMangling::Mangled,
        Language::Cpp,
    );
    assert_eq!(name.demangle(DemangleOptions::complete()), None);
    assert_eq!(name.demangle(DemangleOptions::name_only()), None);
    assert_eq!(symbolic_demangle::demangle(&sym).as_ref(), sym.as_str());
}
