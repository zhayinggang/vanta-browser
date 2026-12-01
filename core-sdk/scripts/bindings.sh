#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --locked -p vanta-core --features bindgen
debug=$(cd "${CARGO_TARGET_DIR:-target}/debug" && pwd)
case "$(uname -s)" in
    Darwin) lib="$debug/libvanta_core.dylib" ;;
    Linux) lib="$debug/libvanta_core.so" ;;
    MINGW*|MSYS*) lib="$debug/vanta_core.dll" ;;
    *) echo "Unsupported host for binding generation" >&2; exit 1 ;;
esac
out="$(dirname "$debug")/bindings"
"$debug/uniffi-bindgen" generate --language kotlin --language swift --no-format --out-dir "$out" "$lib"
test -s "$out/uniffi/vanta_core/vanta_core.kt"
test -s "$out/vanta_core.swift"
test -s "$out/vanta_coreFFI.h"
echo "Generated Kotlin and Swift bindings in $out"
