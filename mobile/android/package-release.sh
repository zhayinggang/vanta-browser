#!/usr/bin/env bash
set -euo pipefail
if (( $# > 1 )); then
    echo "Usage: $0 [path-to-Chromium-APK]" >&2
    exit 2
fi
chromium_apk="${1:-${CHROMIUM_SRC:?Set CHROMIUM_SRC or pass the Chromium APK path}/out/vanta-release/apks/ChromePublic.apk}"
[[ "$chromium_apk" = /* ]] || chromium_apk="$PWD/$chromium_apk"
cd "$(dirname "$0")/../.."

: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK directory}"
: "${VANTA_ANDROID_RELEASE_KEYSTORE_BASE64:?Configure the Android release keystore secret}"
: "${VANTA_ANDROID_RELEASE_KEY_ALIAS:?Configure the Android release key alias secret}"
: "${VANTA_ANDROID_RELEASE_STORE_PASSWORD:?Configure the Android release store password secret}"
: "${VANTA_ANDROID_RELEASE_KEY_PASSWORD:?Configure the Android release key password secret}"

build_tools="$ANDROID_HOME/build-tools/36.0.0"
test -s "$chromium_apk"
test -x "$build_tools/zipalign"
test -x "$build_tools/apksigner"

umask 077
scratch=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/vanta-android.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
export VANTA_ANDROID_RELEASE_KEYSTORE="$scratch/release.keystore"
printf '%s' "$VANTA_ANDROID_RELEASE_KEYSTORE_BASE64" | base64 --decode > "$VANTA_ANDROID_RELEASE_KEYSTORE"
unset VANTA_ANDROID_RELEASE_KEYSTORE_BASE64

mobile/android/gradlew -p mobile/android assembleRelease bundleRelease --no-daemon --no-configuration-cache
outputs=mobile/android/app/build/outputs
host_apk="$outputs/apk/release/app-release.apk"
host_aab="$outputs/bundle/release/app-release.aab"

# The host's signature-level Chromium bridge requires both APKs to use one key.
"$build_tools/zipalign" -f -P 16 4 "$chromium_apk" "$scratch/aligned.apk"
"$build_tools/apksigner" sign --ks "$VANTA_ANDROID_RELEASE_KEYSTORE" \
    --ks-key-alias "$VANTA_ANDROID_RELEASE_KEY_ALIAS" \
    --ks-pass env:VANTA_ANDROID_RELEASE_STORE_PASSWORD --key-pass env:VANTA_ANDROID_RELEASE_KEY_PASSWORD \
    --out "$scratch/vanta-chromium-arm64.apk" "$scratch/aligned.apk"

fingerprint() {
    "$build_tools/apksigner" verify --print-certs "$1" | awk '/^Signer #[0-9]+ certificate SHA-256 digest:/ {print $NF}'
}
host_fingerprint=$(fingerprint "$host_apk")
chromium_fingerprint=$(fingerprint "$scratch/vanta-chromium-arm64.apk")
if [[ -z "$host_fingerprint" || "$host_fingerprint" != "$chromium_fingerprint" ]]; then
    echo 'The Android host and Chromium APK signatures must match.' >&2
    exit 1
fi
jarsigner -verify "$host_aab"
keytool -printcert -jarfile "$host_aab" > /dev/null

output=dist-package/vanta-android-arm64
mkdir -p "$output"
cp "$host_apk" "$output/vanta-android-arm64.apk"
cp "$host_aab" "$output/vanta-android-arm64.aab"
cp "$scratch/vanta-chromium-arm64.apk" "$output/"
