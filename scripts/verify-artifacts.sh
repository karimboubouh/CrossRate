#!/usr/bin/env bash
#
# Verify a CrossRate Android release APK without any signing secrets.
#
# Checks:
#   - APK exists and its SHA-256 matches the entry in SHA256SUMS
#   - APK signature verifies and is not the Android debug key
#   - package id, version, ABI and debuggable flag
#
# Usage:
#   scripts/verify-artifacts.sh [path/to/app.apk]
#
# Defaults to the newest APK under artifacts/mobile. Override the expected
# package with EXPECTED_PACKAGE if needed. Requires Android build-tools
# (apksigner + aapt2/aapt), discoverable through ANDROID_HOME,
# ANDROID_SDK_ROOT, local.properties, or a common SDK location.
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
ARTIFACTS_DIR="$ROOT/artifacts/mobile"
EXPECTED_PACKAGE="${EXPECTED_PACKAGE:-com.crossrate.mobile}"

PASS_COUNT=0
FAIL_COUNT=0
SUMMARY=()

pass() {
    PASS_COUNT=$((PASS_COUNT + 1))
    SUMMARY+=("PASS  $*")
    printf '[PASS] %s\n' "$*"
}

fail() {
    FAIL_COUNT=$((FAIL_COUNT + 1))
    SUMMARY+=("FAIL  $*")
    printf '[FAIL] %s\n' "$*" >&2
}

info() {
    SUMMARY+=("INFO  $*")
    printf '[INFO] %s\n' "$*"
}

die() {
    printf 'ERROR: %s\n' "$*" >&2
    exit 2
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
        # Gradle escapes the drive colon and spaces on Windows.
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

    # Newest version first. BSD sort supports this key syntax.
    while IFS= read -r version; do
        [ -n "$version" ] || continue
        candidate="$sdk/build-tools/$version"
        if [ -x "$candidate/apksigner" ] &&
            { [ -x "$candidate/aapt2" ] || [ -x "$candidate/aapt" ]; }; then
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

print_summary() {
    local line
    printf '\n== Summary ==\n'
    for line in "${SUMMARY[@]}"; do
        printf '%s\n' "$line"
    done
    printf '\n%d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
    if [ "$FAIL_COUNT" -eq 0 ]; then
        printf 'RESULT: PASS\n'
    else
        printf 'RESULT: FAIL\n'
    fi
}

# ---------------------------------------------------------------- input ----

APK="${1:-}"
if [ -z "$APK" ]; then
    for candidate in "$ARTIFACTS_DIR"/*.apk; do
        [ -f "$candidate" ] || continue
        if [ -z "$APK" ] || [ "$candidate" -nt "$APK" ]; then
            APK="$candidate"
        fi
    done
fi

if [ -z "$APK" ]; then
    printf 'ERROR: no APK supplied and none found in %s\n' "$ARTIFACTS_DIR" >&2
    exit 2
fi
if [ ! -f "$APK" ]; then
    printf 'ERROR: APK not found: %s\n' "$APK" >&2
    exit 2
fi

APK_DIR=$(cd "$(dirname "$APK")" && pwd)
APK="$APK_DIR/$(basename "$APK")"
APK_NAME=$(basename "$APK")

command -v sha256sum >/dev/null 2>&1 ||
    command -v shasum >/dev/null 2>&1 ||
    die "no SHA-256 tool found (need sha256sum or shasum)"

printf '== CrossRate Android artifact verification ==\n'
printf 'APK: %s\n' "$APK"

# -------------------------------------------------------------- tooling ----

SDK=$(detect_android_sdk || true)
BUILD_TOOLS=""
if [ -n "$SDK" ]; then
    BUILD_TOOLS=$(find_build_tools "$SDK" || true)
fi

APKSIGNER=""
AAPT=""
if [ -n "$BUILD_TOOLS" ]; then
    info "Android SDK: $SDK"
    info "Android build-tools: $BUILD_TOOLS"
    if [ -x "$BUILD_TOOLS/apksigner" ]; then
        APKSIGNER="$BUILD_TOOLS/apksigner"
    fi
    if [ -x "$BUILD_TOOLS/aapt2" ]; then
        AAPT="$BUILD_TOOLS/aapt2"
    elif [ -x "$BUILD_TOOLS/aapt" ]; then
        AAPT="$BUILD_TOOLS/aapt"
    fi
else
    info "Android SDK/build-tools: not found in the usual locations"
fi

if [ -z "$APKSIGNER" ] && command -v apksigner >/dev/null 2>&1; then
    APKSIGNER=$(command -v apksigner)
fi
if [ -z "$AAPT" ]; then
    if command -v aapt2 >/dev/null 2>&1; then
        AAPT=$(command -v aapt2)
    elif command -v aapt >/dev/null 2>&1; then
        AAPT=$(command -v aapt)
    fi
fi

if [ -n "$APKSIGNER" ]; then
    pass "apksigner available"
else
    fail "apksigner not found; install Android build-tools or set ANDROID_HOME"
fi
if [ -n "$AAPT" ]; then
    pass "aapt2/aapt available"
else
    fail "aapt2/aapt not found; install Android build-tools or set ANDROID_HOME"
fi

# ----------------------------------------------------------------- hash ----

APK_HASH=$(sha256_of "$APK") || die "failed to compute SHA-256"
info "APK SHA-256: $APK_HASH"
info "APK size: $(wc -c <"$APK" | tr -d ' ') bytes"

SUMS_FILE="$APK_DIR/SHA256SUMS"
if [ ! -f "$SUMS_FILE" ]; then
    fail "SHA256SUMS not found next to the APK ($SUMS_FILE)"
else
    EXPECTED_HASH=$(awk -v name="$APK_NAME" '
        {
            file = $2
            sub(/^\*/, "", file)
            if (file == name) {
                print $1
                exit
            }
        }
    ' "$SUMS_FILE")

    if [ -z "$EXPECTED_HASH" ]; then
        fail "SHA256SUMS has no entry for $APK_NAME"
    elif [ "$EXPECTED_HASH" = "$APK_HASH" ]; then
        pass "SHA256SUMS matches $APK_NAME"
    else
        fail "SHA256SUMS mismatch for $APK_NAME (recorded $EXPECTED_HASH)"
    fi
fi

# ------------------------------------------------------------ signature ----

SIG_OUT=""
SIG_OK=0
if [ -n "$APKSIGNER" ]; then
    if SIG_OUT=$("$APKSIGNER" verify --verbose --print-certs "$APK" 2>&1); then
        SIG_OK=1
    fi
fi

if [ "$SIG_OK" -eq 1 ]; then
    pass "APK signature verifies with apksigner"

    SCHEME=""
    for candidate in v3.2 v3.1 v3 v2; do
        if printf '%s\n' "$SIG_OUT" |
            grep -q "Verified using ${candidate} scheme .*: true"; then
            SCHEME="$candidate"
            break
        fi
    done
    if [ -n "$SCHEME" ]; then
        pass "APK uses APK Signature Scheme $SCHEME"
    else
        fail "APK has no v2/v3 signature scheme"
    fi

    SIGNER_DN=$(printf '%s\n' "$SIG_OUT" |
        sed -n 's/^.*Signer.*certificate DN: //p' | head -n 1)
    SIGNER_SHA=$(printf '%s\n' "$SIG_OUT" |
        sed -n 's/^.*Signer.*certificate SHA-256 digest: //p' | head -n 1)
    [ -n "$SIGNER_DN" ] && info "Signer: $SIGNER_DN"
    [ -n "$SIGNER_SHA" ] && info "Signer certificate SHA-256: $SIGNER_SHA"

    if printf '%s' "$SIGNER_DN" | grep -qi 'Android Debug'; then
        fail "APK is signed with the Android debug key"
    elif [ -z "$SIGNER_DN" ]; then
        fail "apksigner did not report a signer certificate"
    else
        pass "APK is not signed with the Android debug key"
    fi
else
    fail "APK signature verification failed"
    if [ -n "$SIG_OUT" ]; then
        printf '%s\n' "$SIG_OUT" >&2
    fi
fi

# ------------------------------------------------------ package / manifest --

if [ -n "$AAPT" ]; then
    BADGING=""
    if BADGING=$("$AAPT" dump badging "$APK" 2>/dev/null); then
        PACKAGE_NAME=$(printf '%s\n' "$BADGING" |
            sed -n "s/^package: name='\([^']*\)'.*/\1/p" | head -n 1)
        VERSION_NAME=$(printf '%s\n' "$BADGING" |
            sed -n "s/^package: .*versionName='\([^']*\)'.*/\1/p" | head -n 1)
        VERSION_CODE=$(printf '%s\n' "$BADGING" |
            sed -n "s/^package: .*versionCode='\([^']*\)'.*/\1/p" | head -n 1)

        if [ "$PACKAGE_NAME" = "$EXPECTED_PACKAGE" ]; then
            pass "Package id is $PACKAGE_NAME"
        elif [ -z "$PACKAGE_NAME" ]; then
            fail "could not read package id from the APK"
        else
            fail "Package id is $PACKAGE_NAME (expected $EXPECTED_PACKAGE)"
        fi

        if [ -n "$VERSION_NAME" ]; then
            info "Version: $VERSION_NAME (versionCode $VERSION_CODE)"
        fi

        ABIS=$(printf '%s\n' "$BADGING" |
            sed -n 's/^native-code: //p' |
            tr -d "'" | tr ' ' '\n' | sed '/^$/d' | sort -u |
            paste -sd ',' -)
        if [ "$ABIS" = "arm64-v8a" ]; then
            pass "ABI is arm64-v8a only"
        elif [ -z "$ABIS" ]; then
            fail "APK contains no native-code ABIs"
        else
            fail "Unexpected ABI set: $ABIS (expected arm64-v8a only)"
        fi

        if printf '%s\n' "$BADGING" | grep -q '^application-debuggable'; then
            fail "APK is debuggable"
        else
            pass "APK is not debuggable"
        fi
    else
        fail "aapt could not read the APK manifest"
    fi
fi

# -------------------------------------------------------------- summary ----

print_summary

if [ "$FAIL_COUNT" -ne 0 ]; then
    exit 1
fi
