These files are an `-O2` Emscripten build with a source map instead of DWARF. `divide` is
inlined into `compute`.

To rebuild:

```sh
emcc app.c -O2 -gsource-map -Wl,--build-id -o app.js
```

emcc version used: 7.0.1

The build also writes `app.js`, the Emscripten loader. It is not committed, because only
`app.wasm` and `app.wasm.map` are needed.

## Viewing the mapping

```sh
# Disassembly with addresses (brew install wabt)
wasm-objdump -d app.wasm

# Every source map entry: address, file, 1-based line (empty = no source)
uv run --no-project --with sourcemap python3 -c "
import sourcemap
for t in sourcemap.load(open('app.wasm.map')):
    print(hex(t.dst_col), t.src, t.src_line + 1 if t.src else '')
"
```

The addresses in both outputs are the same numbers (byte offsets into `app.wasm`), so the two
can be read side by side.

The map also has an entry with no source at the end address of most function bodies
(Emscripten's end-of-function markers). These fall outside every function body, and
`WasmSourceMapObject` leaves them out.
