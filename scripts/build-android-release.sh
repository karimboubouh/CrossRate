#!/usr/bin/env bash
#
# Build and publish the signed CrossRate Android release APK.
#
#   pnpm build
#   tauri android build --apk --target aarch64
#   copy the signed APK to artifacts/mobile/CrossRate-<version>-android-arm64.apk
#   regenerate artifacts/mobile/SHA256SUMS
#
# The script refuses to run without src-tauri/gen/android/keystore.properties,
# and refuses to publish an APK that is not verifiably release-signed. It never
# reads, prints or copies keystore passwords.
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
ARTIFACTS_DIR="$ROOT/artifacts/mobile"
KEYSTORE_PROPS="$ROOT/src-tauri/gen/android/keystore.properties"

die() {
    printf 'ERROR: %s\n' "$*" >&2
    exit 1
}

require_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        die "required tool '$1' not found in PATH"
    fi
}

detect_android_sdk() {
    local candidate props line
    for candidate in "${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}"; do
        if [ -n "$candidate" ] && [ -d "$candidate" ]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done

    props="$ROOT/src-tauri/gen/android/local.properties"
    if [ -f "$props" ]; then
        line=$(sed -n 's/^sdk\.dir=//p' "$props" | head -n 1)
        line=${line//\\:/:}
        line=${line//\\ / }
        if [ -n "$line" ] && [ -d "$line" ]; then
            printf '%s\n' "$line"
            return 0
        fi
    fi

    for candidate in \
        "$HOME/Library/Android/sdk" \
        "$HOME/Android/Sdk" \
        "/usr/local/share/android-sdk" \
        "/opt/android-sdk"; do
        if [ -d "$candidate" ]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done

    return 1
}

find_build_tools() {
    local sdk="$1" version candidate
    [ -d "$sdk/build-tools" ] || return 1

    while IFS= read -r version; do
        [ -n "$version" ] || continue
        candidate="$sdk/build-tools/$version"
        if [ -x "$candidate/apksigner" ]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done < <(ls -1 "$sdk/build-tools" 2>/dev/null |
        sort -t. -k1,1nr -k2,2nr -k3,3nr)

    return 1
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        return 1
    fi
}

regenerate_sums() {
    local dir="$1" files=() file tmp
    shopt -s nullglob
    for file in "$dir"/*.apk "$dir"/*.ipa; do
        files+=("$file")
    done
    shopt -u nullglob

    if [ "${#files[@]}" -eq 0 ]; then
        return 0
    fi

    tmp="$dir/SHA256SUMS.tmp"
    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$dir" && sha256sum "${files[@]##*/}") >"$tmp"
    else
        (cd "$dir" && shasum -a 256 "${files[@]##*/}") >"$tmp"
    fi
    mv "$tmp" "$dir/SHA256SUMS"
}

cd "$ROOT"

# ------------------------------------------------------- preconditions ----

if [ ! -f "$KEYSTORE_PROPS" ]; then
    cat >&2 <<'EOF'
ERROR: src-tauri/gen/android/keystore.properties is missing.

Refusing to build: without it Gradle produces an unsigned release APK, which
must never be published as a release artifact. Restore the signing material
(keystore + keystore.properties) before running this script.
EOF
    exit 1
fi

# Verify the keystore referenced by the properties file exists, without
# reading or printing any credential values.
STORE_FILE=$(sed -n 's/^[[:space:]]*storeFile[[:space:]]*=[[:space:]]*//p' \
    "$KEYSTORE_PROPS" | head -n 1)
if [ -n "$STORE_FILE" ]; then
    case "$STORE_FILE" in
        /*) KEYSTORE_PATH="$STORE_FILE" ;;
        *) KEYSTORE_PATH="$ROOT/src-tauri/gen/android/app/$STORE_FILE" ;;
    esac
    if [ ! -f "$KEYSTORE_PATH" ]; then
        die "the release keystore referenced by keystore.properties is missing"
    fi
fi

require_cmd pnpm
require_cmd node
require_cmd java

if ! pnpm exec tauri --version >/dev/null 2>&1; then
    die "the Tauri CLI is not available (run 'pnpm install')"
fi

SDK=$(detect_android_sdk || true)
if [ -z "$SDK" ]; then
    die "Android SDK not found; set ANDROID_HOME or create src-tauri/gen/android/local.properties"
fi
if [ -z "${ANDROID_HOME:-}" ]; then
    export ANDROID_HOME="$SDK"
fi

BUILD_TOOLS=$(find_build_tools "$SDK" || true)
if [ -z "$BUILD_TOOLS" ]; then
    die "Android build-tools with apksigner not found under $SDK/build-tools"
fi
APKSIGNER="$BUILD_TOOLS/apksigner"

if ! command -v sha256sum >/dev/null 2>&1 &&
    ! command -v shasum >/dev/null 2>&1; then
    die "no SHA-256 tool found (need sha256sum or shasum)"
fi

VERSION=$(node -p "require('./src-tauri/tauri.conf.json').version" 2>/dev/null || true)
if [ -z "$VERSION" ] || [ "$VERSION" = "undefined" ]; then
    VERSION=$(node -p "require('./package.json').version" 2>/dev/null || true)
fi
[ -n "$VERSION" ] || die "could not determine the application version"

printf '== CrossRate Android release build ==\n'
printf 'Version: %s\n' "$VERSION"
printf 'Android SDK: %s\n' "$SDK"
printf 'Build-tools: %s\n' "$BUILD_TOOLS"

# --------------------------------------------------------------- build ----

MARKER=$(mktemp "${TMPDIR:-/tmp}/crossrate-android-build.XXXXXX")
trap 'rm -f "$MARKER"' EXIT

printf '\n==> pnpm build\n'
pnpm build

printf '\n==> tauri android build --apk --target aarch64\n'
pnpm exec tauri android build --apk --target aarch64

OUTPUT_ROOT="$ROOT/src-tauri/gen/android/app/build/outputs/apk"
[ -d "$OUTPUT_ROOT" ] || die "Android APK output directory not found: $OUTPUT_ROOT"

APK_OUT=""
while IFS= read -r candidate; do
    [ -f "$candidate" ] || continue
    case "$candidate" in
        *release*.apk) ;;
        *) continue ;;
    esac
    case "$candidate" in
        *unsigned*) continue ;;
    esac
    if [ -z "$APK_OUT" ] || [ "$candidate" -nt "$APK_OUT" ]; then
        APK_OUT="$candidate"
    fi
done < <(find "$OUTPUT_ROOT" -type f -name '*.apk' -newer "$MARKER" -print 2>/dev/null)

if [ -z "$APK_OUT" ]; then
    die "no release APK produced by this build was found under $OUTPUT_ROOT"
fi

printf '\nBuilt APK: %s\n' "$APK_OUT"

# ------------------------------------------- release-signature gate -------

SIG_OUT=""
if ! SIG_OUT=$("$APKSIGNER" verify --verbose --print-certs "$APK_OUT" 2>&1); then
    printf '%s\n' "$SIG_OUT" >&2
    die "built APK is not signed; refusing to publish it"
fi

if ! printf '%s\n' "$SIG_OUT" |
    grep -qE 'Verified using v[23](\.[12])? scheme .*: true'; then
    die "built APK has no v2/v3 signature scheme; refusing to publish it"
fi

SIGNER_DN=$(printf '%s\n' "$SIG_OUT" |
    sed -n 's/^.*Signer.*certificate DN: //p' | head -n 1)
if [ -z "$SIGNER_DN" ]; then
    die "apksigner reported no signer certificate; refusing to publish the APK"
fi
if printf '%s' "$SIGNER_DN" | grep -qi 'Android Debug'; then
    die "built APK is signed with the Android debug key; refusing to publish it"
fi

printf 'Signer: %s\n' "$SIGNER_DN"
printf 'Signer certificate SHA-256: %s\n' \
    "$(printf '%s\n' "$SIG_OUT" |
        sed -n 's/^.*Signer.*certificate SHA-256 digest: //p' | head -n 1)"

# -------------------------------------------------------------- publish ----

mkdir -p "$ARTIFACTS_DIR"
DEST="$ARTIFACTS_DIR/CrossRate-${VERSION}-android-arm64.apk"
cp "$APK_OUT" "$DEST"

APK_HASH=$(sha256_of "$DEST") || die "failed to compute SHA-256 of $DEST"
regenerate_sums "$ARTIFACTS_DIR"

printf '\nPublished: %s\n' "$DEST"
printf 'SHA-256:   %s\n' "$APK_HASH"
printf 'Updated:   %s\n' "$ARTIFACTS_DIR/SHA256SUMS"

# Re-run the independent verifier so the published artifact, not just the
# intermediate build output, is checked.
if [ -x "$ROOT/scripts/verify-artifacts.sh" ]; then
    printf '\n==> scripts/verify-artifacts.sh\n'
    "$ROOT/scripts/verify-artifacts.sh" "$DEST"
fi

printf '\nAndroid release build complete.\n'
