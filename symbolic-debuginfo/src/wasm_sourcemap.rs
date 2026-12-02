//! Support for WASM modules that ship a source map instead of DWARF.
//!
//! Emscripten (`-gsource-map`) and dart2wasm can write a source map next to a `.wasm` module. A
//! WASM source map is a regular Source Map v3 file with one twist: every mapping is on generated
//! line `0`, and the generated column is a byte offset into the module. That offset is the same
//! address SymCaches use, so a module plus its source map has enough information to build one.
use std::iter;

use crate::base::*;
use crate::sourcebundle::SourceFileDescriptor;
use crate::wasm::{WasmObject, WasmSymbolIterator};
use symbolic_common::{Arch, CodeId, DebugId, Language, Name, NameMangling};
use thiserror::Error;

/// Errors from reading a `WasmSourceMap` file.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum WasmSourceMapError {
    /// The file wasn't valid `WasmSourceMap`.
    #[error("invalid Source Map")]
    Parse(#[from] sourcemap::Error),
    /// Unsupported source map format
    #[error("unsupported source map format, only regular source maps are supported")]
    UnsupportedFormat,
    /// A token was found in a line other than 0, not a `WasmSourceMap`
    #[error("mapping on generated line {0}, not a WASM source map")]
    NotWasm(u32),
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
pub type WasmSourceMapFunctionIterator<'session> =
    std::vec::IntoIter<Result<Function<'session>, WasmSourceMapError>>;

/// A parsed and validated WASM source map.
#[derive(Debug)]
pub struct WasmSourceMap {
    map: sourcemap::SourceMap,
}

impl WasmSourceMap {
    /// Parses and validates a WASM source map.
    ///
    /// # Errors
    ///
    /// - [`WasmSourceMapError::Parse`] if the data is not a valid source map.
    /// - [`WasmSourceMapError::UnsupportedFormat`] for index and Hermes source maps.
    /// - [`WasmSourceMapError::NotWasm`] if a mapping is on a generated line other than `0`.
    pub fn parse(data: &[u8]) -> Result<Self, WasmSourceMapError> {
        let wasm_source = sourcemap::decode_slice(data)?;

        let map = match wasm_source {
            sourcemap::DecodedMap::Regular(map) => map,
            _ => return Err(WasmSourceMapError::UnsupportedFormat),
        };

        // This is a heuristic to verify if this file is probably a `WasmSourceMap`,
        // Emscripten and dart2wasm puts everything in line 0, using the columns as the
        // byte offset within the file, so if any of the tokens on the map shows
        // a line other than 0, then we know this is not a Wasm file
        //
        // A JavaScript map for a single-line minified file also has every token
        // on line 0, so it would pass. This check is just a cheap sanity filter, not proof.
        //
        // The real test is the debug id: `WasmSourceMapObject::new` rejects a map whose
        // debug id doesn't match the module's.
        for token in map.tokens() {
            if token.get_dst_line() != 0 {
                return Err(WasmSourceMapError::NotWasm(token.get_dst_line()));
            }
        }

        Ok(WasmSourceMap { map })
    }

    /// Returns the `debug_id` embedded in this map, or `None` if it has none
    pub fn debug_id(&self) -> Option<DebugId> {
        self.map.get_debug_id()
    }
}

/// A debug session for a [`WasmSourceMapObject`].
pub struct WasmSourceMapDebugSession<'object> {
    /// The module's functions: start and size of each body
    symbols: Vec<Symbol<'object>>,
    /// The map's entries as (address, source file, 0-based line), sorted by address
    tokens: Vec<(u64, Option<&'object str>, u32)>,
}

impl<'object> WasmSourceMapDebugSession<'object> {
    /// Builds the function for one module symbol, with its lines from the map.
    fn function(&self, symbol: &Symbol<'object>) -> Function<'object> {
        // The start and end addresses of the body of this symbol
        let start = symbol.address;
        let end = symbol.address + symbol.size;

        // The function's entries are tokens[first..last]: `first` is the first entry at or
        // after `start`, `last` is the first one at or after `end` (so it is not included).
        let first = self.tokens.partition_point(|t| t.0 < start);
        let last = self.tokens.partition_point(|t| t.0 < end);

        // Emscripten's end-of-function markers sit at `end`, outside the body, so they are
        // left out.
        let body = &self.tokens[first..last];

        // One line record per entry. Each record runs until the next entry, or to the end of the
        // function for the last one.
        let mut lines = Vec::new();
        for (i, token) in body.iter().enumerate() {
            let next = body.get(i + 1).map(|n| n.0).unwrap_or(end);
            let size = next - token.0;
            let &(address, source, src_zero_based) = token;

            let (file, line) = match source {
                Some(path) => (FileInfo::from_path(path.as_bytes()), src_zero_based + 1),
                None => (FileInfo::default(), 0),
            };
            let line_info = LineInfo {
                address,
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
    type FileIterator = iter::Empty<Result<FileEntry<'session>, WasmSourceMapError>>;

    // One function per module symbol, with lines from the map.
    fn functions(&'session self) -> Self::FunctionIterator {
        self.symbols
            .iter()
            .map(|symbol| Ok(self.function(symbol)))
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn files(&'session self) -> Self::FileIterator {
        iter::empty()
    }

    fn lookup_type(&'session self, _ty: &TypeRef) -> Result<Option<Type<'session>>, Self::Error> {
        Ok(None)
    }

    fn source_by_path(&self, _path: &str) -> Result<Option<SourceFileDescriptor<'_>>, Self::Error> {
        Ok(None)
    }
}

/// A WASM module together with its [`WasmSourceMap`].
///
/// The module provides the functions (start and size of each body) and the map provides the file
/// and line for each address, so this works for modules without DWARF.
pub struct WasmSourceMapObject<'data> {
    module: WasmObject<'data>,
    map: WasmSourceMap,
}

impl<'data> WasmSourceMapObject<'data> {
    /// Combines a WASM module with its source map.
    ///
    /// # Errors
    ///
    /// [`WasmSourceMapError::DebugIdMismatch`] if the map has an embedded debug id that differs
    /// from the module's. A map without a debug id is accepted.
    pub fn new(module: WasmObject<'data>, map: WasmSourceMap) -> Result<Self, WasmSourceMapError> {
        if let Some(map_id) = map.debug_id()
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
        let mut tokens: Vec<(u64, Option<&str>, u32)> = self
            .map
            .map
            .tokens()
            .map(|t| (t.get_dst_col() as u64, t.get_source(), t.get_src_line()))
            .collect();
        // Sort by address so each function's entries can be found by binary search. The sort must
        // be stable: entries at the same address keep their map order, which decides the one that
        // is kept.
        tokens.sort_by_key(|t| t.0);

        let symbols = self.module.symbols().collect();

        Ok(WasmSourceMapDebugSession { symbols, tokens })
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
