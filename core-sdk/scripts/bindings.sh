#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
case "$host" in
    *-apple-darwin) lib=libvanta_core.dylib; bindgen=uniffi-bindgen ;;
    *-linux-*) lib=libvanta_core.so; bindgen=uniffi-bindgen ;;
    *-pc-windows-*) lib=vanta_core.dll; bindgen=uniffi-bindgen.exe ;;
    *) echo "Unsupported host for binding generation" >&2; exit 1 ;;
esac
cargo build --locked --target "$host" -p vanta-core --features bindgen --lib --bin uniffi-bindgen
target_dir=$(cd "${CARGO_TARGET_DIR:-target}" && pwd)
debug="$target_dir/$host/debug"
out="$target_dir/bindings"
stage=$(mktemp -d "$target_dir/bindings.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
"$debug/$bindgen" generate --language kotlin --language swift --no-format --out-dir "$stage" "$debug/$lib"
for file in uniffi/vanta_core/vanta_core.kt vanta_core.swift vanta_coreFFI.h vanta_coreFFI.modulemap; do
    test -s "$stage/$file"
done
mkdir -p "$out/uniffi/vanta_core"
mv "$stage/uniffi/vanta_core/vanta_core.kt" "$out/uniffi/vanta_core/"
mv "$stage/vanta_core.swift" "$stage/vanta_coreFFI.h" "$stage/vanta_coreFFI.modulemap" "$out/"
echo "Generated Kotlin and Swift bindings in $out"
