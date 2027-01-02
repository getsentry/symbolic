//! Support for WASM Objects (WebAssembly).

/// Tests whether the buffer could contain a WASM object.
pub fn test(data: &[u8]) -> bool {
    data.starts_with(b"\0asm")
}
