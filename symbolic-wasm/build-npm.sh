#!/bin/sh
#
# Build the @sentry/symbolic npm package.
#
# Compiles the symbolic-wasm and symbolic-probe crates to wasm32-unknown-unknown,
# generates JS bindings with wasm-bindgen (web target), optimizes with wasm-opt,
# and packs the npm tarball into symbolic-wasm/npm/. symbolic-wasm becomes the
# package's main export and symbolic-probe its `probe` export.
#
# Requirements:
#   - Rust toolchain with the wasm32-unknown-unknown target
#   - wasm-bindgen-cli matching the wasm-bindgen crate version
#   - wasm-opt (binaryen) — for size optimization (required)
#   - node + npm (for `npm pack` and the packaged-artifact smoke test)
#
# Usage: make npm   (or: sh symbolic-wasm/build-npm.sh)

set -eu

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
NPM_DIR="$SCRIPT_DIR/npm"

if ! command -v wasm-opt >/dev/null 2>&1; then
  echo "error: wasm-opt (binaryen) not found — refusing to package an unoptimized wasm" >&2
  exit 1
fi

# wasm-bindgen requires the CLI version to exactly match the crate version
# (the bindgen schema is unstable between versions). Derive the locked crate
# version and ensure the matching CLI is installed.
WB_TREE=$(cargo tree -p symbolic-wasm -i wasm-bindgen --target wasm32-unknown-unknown)
WB_VERSION=$(sed -n '/wasm-bindgen v/{s/.*wasm-bindgen v\([0-9.]*\).*/\1/p;q;}' <<TREE
$WB_TREE
TREE
)
echo "wasm-bindgen crate version: ${WB_VERSION}"

WB_INSTALLED=""
if command -v wasm-bindgen >/dev/null 2>&1; then
  WB_INSTALLED=$(wasm-bindgen --version)
fi
if [ "$WB_INSTALLED" != "wasm-bindgen $WB_VERSION" ]; then
  echo "Installing wasm-bindgen-cli ${WB_VERSION}..."
  cargo install -f wasm-bindgen-cli --version "$WB_VERSION"
fi

# Builds crate $1 and writes its bindings to $NPM_DIR as $2.js and $2_bg.wasm.
build_wasm() {
  crate=$1
  out_name=$2
  wasm_name=$(printf '%s' "$crate" | tr - _)

  echo "Building $crate for wasm32-unknown-unknown..."
  # Size-optimize the release build via --config overrides (a [profile.release]
  # in a member Cargo.toml would be ignored — it is not the workspace root).
  cargo build -p "$crate" --target wasm32-unknown-unknown --release \
    --config 'profile.release.opt-level="z"' \
    --config 'profile.release.debug=false' \
    --config 'profile.release.lto=true' \
    --config 'profile.release.codegen-units=1' \
    --config 'profile.release.panic="abort"'

  echo "Generating JS bindings for $crate with wasm-bindgen..."
  wasm-bindgen \
    --target web \
    --out-name "$out_name" \
    --out-dir "$NPM_DIR" \
    --omit-default-module-path \
    "$ROOT/target/wasm32-unknown-unknown/release/$wasm_name.wasm"

  echo "Optimizing ${out_name}_bg.wasm with wasm-opt -Oz..."
  wasm-opt -Oz -o "$NPM_DIR/${out_name}_bg.wasm" "$NPM_DIR/${out_name}_bg.wasm"
}

build_wasm symbolic-wasm symbolic
build_wasm symbolic-probe probe

echo "Packing npm tarball + smoke-testing the installed package..."
# `npm test` (in $NPM_DIR) packs the tarball and runs the packaged-artifact
# smoke test against the installed package (exports map, files[], initSync).
npm test --prefix "$NPM_DIR"

for name in symbolic probe; do
  size=$(wc -c < "$NPM_DIR/${name}_bg.wasm")
  echo "${name}_bg.wasm: $((size / 1024)) KB"
done
echo "Done. Tarball in $NPM_DIR"
