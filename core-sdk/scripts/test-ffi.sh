#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
    ""|--build-only) ;;
    *) echo "Usage: $0 [--build-only]" >&2; exit 2 ;;
esac
host=$(rustc -vV | sed -n 's/^host: //p')
target=${CARGO_BUILD_TARGET:-$host}
if [ "$target" != "$host" ] && [ "${1:-}" != --build-only ]; then
    echo "Use --build-only for a cross target. Run make test-sdk on $target for native validation." >&2
    exit 2
fi
cargo build --locked --lib
if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
    debug=$(cd "${CARGO_TARGET_DIR:-target}/$target/debug" && pwd)
else
    debug=$(cd "${CARGO_TARGET_DIR:-target}/debug" && pwd)
fi
binary="$debug/vanta-ffi-smoke"
case "$target" in
    *-apple-darwin|*-linux-*)
        "${CC:-cc}" -std=c11 -Wall -Wextra -Werror -pthread -Iinclude tests/ffi_smoke.c \
            -L"$debug" -lvanta_core "-Wl,-rpath,$debug" -o "$binary" ;;
    *-pc-windows-msvc)
        binary="$binary.exe"
        include=$(cygpath -w "$PWD/include")
        source=$(cygpath -w "$PWD/tests/ffi_smoke.c")
        (
            cd "$debug"
            MSYS2_ARG_CONV_EXCL='*' "${CC:-cl}" /nologo /std:c11 /W4 /WX "/I$include" \
                "$source" vanta_core.dll.lib /Fe:vanta-ffi-smoke.exe
        ) ;;
    *-pc-windows-gnu*)
        binary="$binary.exe"
        "${CC:-gcc}" -std=c11 -Wall -Wextra -Werror -Iinclude tests/ffi_smoke.c \
            "$debug/vanta_core.dll" -o "$binary" ;;
    *) echo "Unsupported C ABI test target: $target" >&2; exit 1 ;;
esac
if [ "${1:-}" = --build-only ]; then
    echo "Linked C ABI smoke test for $target at $binary"
    exit 0
fi
cargo run --locked --example ffi-smoke-driver -- "$binary"
echo "C ABI smoke test passed"
