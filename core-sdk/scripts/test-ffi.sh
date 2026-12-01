#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --locked --lib
debug=$(cd "${CARGO_TARGET_DIR:-target}/debug" && pwd)
case "$(uname -s)" in
    Darwin|Linux)
        "${CC:-cc}" -std=c11 -Wall -Werror -Iinclude tests/ffi_smoke.c -L"$debug" -lvanta_core \
            "-Wl,-rpath,$debug" -o "$debug/vanta-ffi-smoke"
        "$debug/vanta-ffi-smoke" ;;
    MINGW*|MSYS*)
        "${CC:-cc}" -std=c11 -Iinclude tests/ffi_smoke.c "$debug/vanta_core.dll" -o "$debug/vanta-ffi-smoke.exe"
        "$debug/vanta-ffi-smoke.exe" ;;
    *) echo "Unsupported C ABI test host" >&2; exit 1 ;;
esac
echo "C ABI smoke test passed"
