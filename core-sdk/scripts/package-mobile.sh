#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

die() { echo "$*" >&2; exit 1; }

verify=false
android_only=false
case "${1:-}" in
    "") ;;
    --verify) verify=true ;;
    --android-only) android_only=true ;;
    *) die "Usage: $0 [--verify | --android-only]" ;;
esac
test "$#" -le 1 || die "Usage: $0 [--verify | --android-only]"
command -v rustup >/dev/null || die "Install the Rust targets via rustup."

android=aarch64-linux-android
device=aarch64-apple-ios
simulator=aarch64-apple-ios-sim
targets=$android
if ! "$android_only"; then
    test "$(uname -s)" = Darwin || die "Packaging both iOS slices requires macOS with Xcode."
    command -v xcodebuild >/dev/null || die "Install Xcode and select its developer directory."
    targets="$android $device $simulator"
fi
installed=$(rustup target list --installed)
for target in $targets; do
    printf '%s\n' "$installed" | grep -Fxq "$target" || die "Install the missing Rust target with 'rustup target add $target'."
done

case "$(uname -s):$(uname -m)" in
    Darwin:*) ndk_host=darwin-x86_64; default_sdk="$HOME/Library/Android/sdk" ;;
    Linux:x86_64) ndk_host=linux-x86_64; default_sdk="$HOME/Android/Sdk" ;;
    *) die "Use macOS or Linux x64 to build the Android SDK." ;;
esac
ndk=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}
sdk=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$default_sdk}}
if [ -z "$ndk" ] && [ -d "$sdk/ndk" ]; then
    ndk=$(find "$sdk/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -1)
fi
[ -n "$ndk" ] || die "Install the Android NDK or set ANDROID_NDK_HOME."
ndk_bin="$ndk/toolchains/llvm/prebuilt/$ndk_host/bin"
android_clang="$ndk_bin/aarch64-linux-android29-clang"
test -x "$android_clang" || die "Missing Android API 29 ARM64 compiler under ANDROID_NDK_HOME."
test -x "$ndk_bin/llvm-ar" || die "The Android NDK LLVM archiver is missing."

if "$verify"; then
    kotlinc=${VANTA_KOTLINC:-kotlinc}
    command -v "$kotlinc" >/dev/null || die "Install kotlinc or set VANTA_KOTLINC."
    command -v java >/dev/null || die "Install a JDK to run the Kotlin binding test."
    kotlin_classpath=${VANTA_KOTLIN_CLASSPATH:-}
    [ -n "$kotlin_classpath" ] || die "Set VANTA_KOTLIN_CLASSPATH to the Kotlin stdlib, kotlinx-coroutines-core-jvm and JNA jars."
    test -x "$ndk_bin/llvm-readelf" || die "The Android NDK LLVM ELF inspector is missing."
fi

host=$(rustc -vV | sed -n 's/^host: //p')
mkdir -p "${CARGO_TARGET_DIR:-target}"
CARGO_TARGET_DIR=$(cd "${CARGO_TARGET_DIR:-target}" && pwd)
export CARGO_TARGET_DIR
bindings="$CARGO_TARGET_DIR/bindings"
sh scripts/bindings.sh

scratch=$(mktemp -d "$CARGO_TARGET_DIR/mobile.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
package="$scratch/package"
android_lib="$package/android/jniLibs/arm64-v8a/libvanta_core.so"
kotlin_dir="$package/android/kotlin/uniffi/vanta_core"
xcframework="$package/ios/VantaCore.xcframework"
headers="$scratch/headers"
mkdir -p "$(dirname "$android_lib")" "$kotlin_dir"

CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$android_clang" \
    CC_aarch64_linux_android="$android_clang" AR_aarch64_linux_android="$ndk_bin/llvm-ar" \
    cargo rustc --locked -p vanta-core --release --target "$android" --lib -- -C link-arg=-Wl,-z,max-page-size=16384
cp "$CARGO_TARGET_DIR/$android/release/libvanta_core.so" "$android_lib"
cp "$bindings/uniffi/vanta_core/vanta_core.kt" "$kotlin_dir/"

if ! "$android_only"; then
    mkdir -p "$package/ios" "$headers"
    ios_min=16.0
    iphoneos=$(xcrun --sdk iphoneos --show-sdk-path)
    iphonesimulator=$(xcrun --sdk iphonesimulator --show-sdk-path)
    SDKROOT="$iphoneos" IPHONEOS_DEPLOYMENT_TARGET="$ios_min" \
        cargo build --locked --release --target "$device" --lib
    SDKROOT="$iphonesimulator" IPHONEOS_DEPLOYMENT_TARGET="$ios_min" \
        cargo build --locked --release --target "$simulator" --lib
    cp "$bindings/vanta_coreFFI.h" "$headers/"
    cp "$bindings/vanta_coreFFI.modulemap" "$headers/module.modulemap"
    cp "$bindings/vanta_core.swift" "$package/ios/"
    xcodebuild -create-xcframework \
        -library "$CARGO_TARGET_DIR/$device/release/libvanta_core.a" -headers "$headers" \
        -library "$CARGO_TARGET_DIR/$simulator/release/libvanta_core.a" -headers "$headers" \
        -output "$xcframework"
fi

if "$verify"; then
    "$ndk_bin/llvm-readelf" --file-header "$android_lib" > "$scratch/android-header"
    grep -Eq 'Type:[[:space:]]+DYN' "$scratch/android-header"
    grep -Eq 'Machine:[[:space:]]+AArch64' "$scratch/android-header"
    "$ndk_bin/llvm-readelf" --dyn-syms --wide "$android_lib" > "$scratch/android-symbols"
    grep -Eq '[[:space:]]uniffi_vanta_core_fn_func_init$' "$scratch/android-symbols"

    host_lib="$CARGO_TARGET_DIR/$host/debug"
    "$kotlinc" -no-stdlib -no-reflect -classpath "$kotlin_classpath" \
        "$kotlin_dir/vanta_core.kt" tests/KotlinBindingSmoke.kt -d "$scratch/kotlin-smoke.jar"
    java "-Duniffi.component.vanta_core.libraryOverride=$host_lib/libvanta_core.dylib" \
        -cp "$scratch/kotlin-smoke.jar:$kotlin_classpath" KotlinBindingSmokeKt

    xcrun --sdk macosx swiftc -parse-as-library -module-cache-path "$scratch/swift-cache" \
        -I "$headers" "$package/ios/vanta_core.swift" tests/SwiftBindingSmoke.swift \
        -L "$host_lib" -lvanta_core -Xlinker -rpath -Xlinker "$host_lib" -o "$scratch/swift-host"
    "$scratch/swift-host"

    for slice in ios-arm64 ios-arm64-simulator; do
        slice_dir="$xcframework/$slice"
        xcrun lipo -verify_arch arm64 "$slice_dir/libvanta_core.a"
        case "$slice" in
            ios-arm64)
                sdk_name=iphoneos
                sysroot="$iphoneos"
                triple="arm64-apple-ios$ios_min" ;;
            ios-arm64-simulator)
                sdk_name=iphonesimulator
                sysroot="$iphonesimulator"
                triple="arm64-apple-ios$ios_min-simulator" ;;
        esac
        xcrun --sdk "$sdk_name" swiftc -target "$triple" -sdk "$sysroot" -parse-as-library \
            -module-cache-path "$scratch/swift-cache" -I "$slice_dir/Headers" \
            "$package/ios/vanta_core.swift" tests/SwiftBindingSmoke.swift \
            "$slice_dir/libvanta_core.a" -o "$scratch/swift-$slice"
    done
    echo "Android ARM64 ELF and both linked iOS slices verified"
    if [ -n "${VANTA_IOS_SIMULATOR:-}" ]; then
        xcrun simctl spawn "$VANTA_IOS_SIMULATOR" "$scratch/swift-ios-arm64-simulator"
    fi
fi

out="$CARGO_TARGET_DIR/mobile"
if "$android_only"; then
    mkdir -p "$out"
    out="$out/android"
    package="$package/android"
fi
if [ -e "$out" ]; then
    mv "$out" "$scratch/previous"
fi
if ! mv "$package" "$out"; then
    if [ -e "$scratch/previous" ]; then
        mv "$scratch/previous" "$out"
    fi
    die "Could not publish mobile artifacts to $out."
fi
echo "Packaged mobile SDK in $out"
