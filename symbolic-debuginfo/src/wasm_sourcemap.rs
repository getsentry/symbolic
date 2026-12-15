//! Support for WASM modules that ship a source map instead of DWARF.
//!
//! Emscripten (`-gsource-map`) and dart2wasm can write a source map next to a `.wasm` module. A
//! WASM source map is a regular Source Map v3 file with one twist: every mapping is on generated
//! line `0`, and the generated column is a byte offset into the module. That offset is the same
//! address SymCaches use, so a module plus its source map has enough information to build one.
use std::borrow::Cow;

use crate::base::*;
use crate::sourcebundle::SourceFileDescriptor;
use crate::wasm::{WasmObject, WasmSymbolIterator};
use symbolic_common::{Arch, CodeId, DebugId, Language, Name, NameMangling};
use thiserror::Error;

/// The `sourcemap` crate, re-exported so callers parse maps with the version symbolic uses.
pub use sourcemap;

/// Errors from combining a WASM module with its source map.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum WasmSourceMapError {
    /// The map's embedded debug id doesn't match the module's debug id.
    #[error("debug id mismatch: module {module_id}, source map {map_id}")]
    DebugIdMismatch {
        /// The debug id of the WASM module.
        module_id: DebugId,
        /// The debug id embedded in the source map.
        map_id: DebugId,
    },
}

/// An iterator over functions in a [`WasmSourceMapObject`].
///
/// Builds each function, with its line records, only when it is asked for, so a large map
/// doesn't hold every function's lines in memory at once.
pub struct WasmSourceMapFunctionIterator<'session> {
    session: &'session WasmSourceMapDebugSession<'session>,
    symbols: std::slice::Iter<'session, Symbol<'session>>,
}

impl<'session> Iterator for WasmSourceMapFunctionIterator<'session> {
    type Item = Result<Function<'session>, WasmSourceMapError>;

    fn next(&mut self) -> Option<Self::Item> {
        let symbol = self.symbols.next()?;
        Some(Ok(self.session.function(symbol)))
    }
}

/// One source map entry, as stored in a [`WasmSourceMapDebugSession`].
struct Token<'object> {
    /// Byte offset of this entry in the module.
    address: u64,
    /// Source file of this entry, `None` for compiler-generated code.
    file_name: Option<&'object str>,
    /// 0-based source line of this entry.
    line: u32,
}

/// A debug session for a [`WasmSourceMapObject`].
pub struct WasmSourceMapDebugSession<'object> {
    /// The module's functions: start and size of each body
    symbols: Vec<Symbol<'object>>,
    /// The map's entries, sorted by address
    tokens: Vec<Token<'object>>,
    /// The map's source files, as listed in its `sources`
    sources: Vec<&'object str>,
}

impl<'object> WasmSourceMapDebugSession<'object> {
    /// Builds the function for one module symbol, with its lines from the map.
    fn function(&self, symbol: &Symbol<'object>) -> Function<'object> {
        let start = symbol.address;
        let end = symbol.address + symbol.size;

        let first = self.tokens.partition_point(|t| t.address < start);
        let last = self.tokens.partition_point(|t| t.address < end);

        let body = &self.tokens[first..last];

        let mut lines = Vec::new();
        for (i, token) in body.iter().enumerate() {
            let next = body.get(i + 1).map(|n| n.address).unwrap_or(end);
            let size = next - token.address;

            let (file, line) = match token.file_name {
                Some(path) => (FileInfo::from_path(path.as_bytes()), token.line + 1),
                None => (FileInfo::default(), 0),
            };
            let line_info = LineInfo {
                address: token.address,
                size: Some(size),
                file,
                line: line.into(),
            };
            lines.push(line_info);
        }

        Function {
            address: symbol.address,
            size: symbol.size,
            name: Name::new(
                symbol.name.clone().unwrap_or_default(),
                NameMangling::Unknown,
                Language::Unknown,
            ),
            compilation_dir: &[],
            lines,
            inlinees: Vec::new(),
            inline: false,
            variables: Vec::new(),
        }
    }
}

impl<'session> DebugSession<'session> for WasmSourceMapDebugSession<'_> {
    type Error = WasmSourceMapError;
    type FunctionIterator = WasmSourceMapFunctionIterator<'session>;
    type FileIterator = std::vec::IntoIter<Result<FileEntry<'session>, WasmSourceMapError>>;

    // One function per module symbol, with lines from the map.
    fn functions(&'session self) -> Self::FunctionIterator {
        WasmSourceMapFunctionIterator {
            session: self,
            symbols: self.symbols.iter(),
        }
    }

    // The map's `sources`, the same file names its entries use.
    fn files(&'session self) -> Self::FileIterator {
        self.sources
            .iter()
            .map(|path| {
                Ok(FileEntry::new(
                    Cow::Borrowed(&[]),
                    FileInfo::from_path(path.as_bytes()),
                ))
            })
            .collect::<Vec<_>>()
            .into_iter()
    }

    // Source maps carry no type information.
    fn lookup_type(&'session self, _ty: &TypeRef) -> Result<Option<Type<'session>>, Self::Error> {
        Ok(None)
    }

    // A map can embed sources in `sourcesContent`, but Emscripten and dart2wasm leave it out by
    // default, and nothing reads them from here yet.
    fn source_by_path(&self, _path: &str) -> Result<Option<SourceFileDescriptor<'_>>, Self::Error> {
        Ok(None)
    }
}

/// A WASM module together with its source map.
///
/// The module provides the functions (start and size of each body) and the map provides the file
/// and line for each address, so this works for modules without DWARF.
pub struct WasmSourceMapObject<'data> {
    module: WasmObject<'data>,
    map: sourcemap::SourceMap,
}

impl<'data> WasmSourceMapObject<'data> {
    /// Combines a WASM module with its source map.
    ///
    /// # Errors
    ///
    /// [`WasmSourceMapError::DebugIdMismatch`] if the map has an embedded debug id that differs
    /// from the module's. A map without a debug id is accepted.
    pub fn new(
        module: WasmObject<'data>,
        map: sourcemap::SourceMap,
    ) -> Result<Self, WasmSourceMapError> {
        if let Some(map_id) = map.get_debug_id()
            && map_id != module.debug_id()
        {
            Err(WasmSourceMapError::DebugIdMismatch {
                module_id: module.debug_id(),
                map_id,
            })
        } else {
            Ok(WasmSourceMapObject { module, map })
        }
    }
}

impl<'data: 'object, 'object> ObjectLike<'data, 'object> for WasmSourceMapObject<'data> {
    type Error = WasmSourceMapError;
    type SymbolIterator = WasmSymbolIterator<'data, 'object>;
    type Session = WasmSourceMapDebugSession<'object>;

    // Identity and symbols come from the module.

    fn debug_id(&self) -> DebugId {
        self.module.debug_id()
    }

    fn code_id(&self) -> Option<CodeId> {
        self.module.code_id()
    }

    fn arch(&self) -> Arch {
        self.module.arch()
    }

    fn kind(&self) -> ObjectKind {
        self.module.kind()
    }

    fn load_address(&self) -> u64 {
        self.module.load_address()
    }

    fn has_symbols(&self) -> bool {
        self.module.has_symbols()
    }

    fn symbols(&'object self) -> WasmSymbolIterator<'data, 'object> {
        self.module.symbols()
    }

    fn symbol_map(&self) -> SymbolMap<'data> {
        self.module.symbol_map()
    }

    fn is_malformed(&self) -> bool {
        self.module.is_malformed()
    }

    // Debug information comes from the map.

    /// Always `true`: the source map is the debug information.
    fn has_debug_info(&self) -> bool {
        true
    }

    fn debug_session(&'object self) -> Result<Self::Session, Self::Error> {
        // Collect the map's tokens once
        let mut tokens: Vec<Token> = self
            .map
            .tokens()
            .map(|t| Token {
                address: t.get_dst_col() as u64,
                file_name: t.get_source(),
                line: t.get_src_line(),
            })
            .collect();
        // Sort by address so each function's entries can be found by binary search. The sort must
        // be stable: entries at the same address keep their map order, and the last one is kept.
        tokens.sort_by_key(|t| t.address);

        let symbols = self.module.symbols().collect();
        let sources = self.map.sources().collect();

        Ok(WasmSourceMapDebugSession {
            symbols,
            tokens,
            sources,
        })
    }

    fn has_unwind_info(&self) -> bool {
        false
    }

    fn has_sources(&self) -> bool {
        false
    }

    /// Always [`FileFormat::Wasm`], the format of the module.
    fn file_format(&self) -> FileFormat {
        FileFormat::Wasm
    }
}
