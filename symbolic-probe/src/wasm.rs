//! JS bindings, exported from `@sentry/symbolic/probe`.

use std::error::Error;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use symbolic_common::DebugId;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// Reads a file through a JS `(offset, length) => Uint8Array` callback.
struct JsReader {
    read: js_sys::Function,
    size: u64,
    pos: u64,
}

// SAFETY: `wasm32-unknown-unknown` without the `atomics` feature runs on a single thread, so a
// `JsReader` never crosses threads. The `pdb` crate asks for `Send` because it allows sending a
// `PDB` across threads natively.
unsafe impl Send for JsReader {}

impl fmt::Debug for JsReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsReader")
            .field("size", &self.size)
            .field("pos", &self.pos)
            .finish_non_exhaustive()
    }
}

impl Read for JsReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = (buf.len() as u64).min(self.size.saturating_sub(self.pos)) as usize;
        if len == 0 {
            return Ok(0);
        }

        let value = self
            .read
            .call2(
                &JsValue::NULL,
                &JsValue::from_f64(self.pos as f64),
                &JsValue::from_f64(len as f64),
            )
            .map_err(|err| io::Error::other(format!("read callback threw: {err:?}")))?;
        let bytes = value
            .dyn_into::<js_sys::Uint8Array>()
            .map_err(|_| io::Error::other("read callback must return a Uint8Array"))?;
        if bytes.length() as usize != len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "read callback returned {} bytes at offset {}, expected {len}",
                    bytes.length(),
                    self.pos
                ),
            ));
        }

        bytes.copy_to(&mut buf[..len]);
        self.pos += len as u64;
        Ok(len)
    }
}

impl Seek for JsReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new = match pos {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.size.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        };
        self.pos = new.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "seek before start of file")
        })?;
        Ok(self.pos)
    }
}

/// The metadata of an object in a debug information file.
///
/// Its getters match the ones of the same name on `ObjectFile` in `@sentry/symbolic`.
#[wasm_bindgen(js_name = ObjectInfo)]
pub struct JsObjectInfo {
    inner: crate::ObjectInfo,
}

#[wasm_bindgen(js_class = ObjectInfo)]
impl JsObjectInfo {
    /// The object's debug identifier (the canonical `debug_id`).
    #[wasm_bindgen(getter, js_name = debugId)]
    pub fn debug_id(&self) -> String {
        self.inner.debug_id.to_string()
    }

    /// The object's code identifier, if available.
    #[wasm_bindgen(getter, js_name = codeId)]
    pub fn code_id(&self) -> Option<String> {
        self.inner.code_id.as_ref().map(ToString::to_string)
    }

    /// The CPU architecture name (e.g. `x86_64`, `arm64`).
    #[wasm_bindgen(getter)]
    pub fn arch(&self) -> String {
        self.inner.arch.to_string()
    }

    /// The object file format name (e.g. `pdb`).
    #[wasm_bindgen(getter, js_name = fileFormat)]
    pub fn file_format(&self) -> String {
        self.inner.file_format.to_owned()
    }

    /// The object kind (e.g. `dbg`).
    #[wasm_bindgen(getter)]
    pub fn kind(&self) -> String {
        self.inner.kind.to_owned()
    }

    /// Whether the object contains a symbol table.
    #[wasm_bindgen(getter, js_name = hasSymbols)]
    pub fn has_symbols(&self) -> bool {
        self.inner.has_symbols
    }

    /// Whether the object contains debug information.
    #[wasm_bindgen(getter, js_name = hasDebugInfo)]
    pub fn has_debug_info(&self) -> bool {
        self.inner.has_debug_info
    }

    /// Whether the object contains stack-unwinding information.
    #[wasm_bindgen(getter, js_name = hasUnwindInfo)]
    pub fn has_unwind_info(&self) -> bool {
        self.inner.has_unwind_info
    }

    /// Whether the object embeds its own source code.
    #[wasm_bindgen(getter, js_name = hasSources)]
    pub fn has_sources(&self) -> bool {
        self.inner.has_sources
    }
}

/// Reads the metadata of an object file through `read`, without loading the whole file.
///
/// `read(offset, length)` must return a `Uint8Array` with exactly `length` bytes of the file,
/// starting at `offset`. It is called synchronously (for example with `fs.readSync`), and only
/// for the parts of the file that are needed. `size` is the size of the file in bytes.
///
/// Only PDB files are supported so far. For any other format this returns `undefined`, and the
/// file has to be parsed with `Archive` from `@sentry/symbolic` instead.
#[wasm_bindgen(js_name = probeObject)]
pub fn probe_object(read: js_sys::Function, size: f64) -> Result<Option<JsObjectInfo>, JsError> {
    let reader = JsReader {
        read,
        size: size as u64,
        pos: 0,
    };

    match crate::probe(reader) {
        Ok(info) => Ok(info.map(|inner| JsObjectInfo { inner })),
        Err(err) => {
            let mut message = err.to_string();
            let mut source = err.source();
            while let Some(err) = source {
                message.push_str(": ");
                message.push_str(&err.to_string());
                source = err.source();
            }
            Err(JsError::new(&message))
        }
    }
}

/// Returns the canonical form of a debug ID, as symbolic and Sentry write it.
///
/// Accepts every form symbolic parses, such as hyphenated or bare UUIDs with an optional
/// appendix, and Breakpad IDs. Throws if `id` is not a valid debug ID.
#[wasm_bindgen(js_name = normalizeDebugId)]
pub fn normalize_debug_id(id: &str) -> Result<String, JsError> {
    id.parse::<DebugId>()
        .map(|id| id.to_string())
        .map_err(|_| JsError::new(&format!("invalid debug ID: {id}")))
}
