#!/usr/bin/env bash
#
# Build, verify and publish the signed CrossRate iOS release IPA.
#
#   APPLE_DEVELOPMENT_TEAM=XXXXXXXXXX scripts/build-ios-release.sh
#
# Runs the documented release export:
#   tauri ios build --target aarch64 --export-method ${EXPORT_METHOD:-debugging}
#
# The IPA is unpacked and checked for a real codesign identity, a team/App ID
# match, the aps-environment entitlement and an embedded provisioning profile.
# It is copied to artifacts/mobile only when every check passes; an unsigned
# or ad-hoc IPA exits non-zero and is never published.
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
ARTIFACTS_DIR="$ROOT/artifacts/mobile"
EXPECTED_BUNDLE_ID="${EXPECTED_BUNDLE_ID:-com.crossrate.mobile}"
EXPORT_METHOD="${EXPORT_METHOD:-debugging}"
REQUIRE_PUSH="${REQUIRE_PUSH:-0}"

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
    exit 1
}

require_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        die "required tool '$1' not found in PATH"
    fi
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

cd "$ROOT"

# ------------------------------------------------------- preconditions ----

if [ -z "${APPLE_DEVELOPMENT_TEAM:-}" ]; then
    cat >&2 <<'EOF'
ERROR: APPLE_DEVELOPMENT_TEAM is not set.

Refusing to build. Export the 10-character Apple Developer Team ID, e.g.:
  APPLE_DEVELOPMENT_TEAM=XXXXXXXXXX scripts/build-ios-release.sh
EOF
    exit 1
fi
export APPLE_DEVELOPMENT_TEAM

require_cmd pnpm
require_cmd node
require_cmd xcodebuild
require_cmd xcrun
require_cmd codesign
require_cmd security
require_cmd plutil
require_cmd unzip

if ! pnpm exec tauri --version >/dev/null 2>&1; then
    die "the Tauri CLI is not available (run 'pnpm install')"
fi

IDENTITY_COUNT=$(security find-identity -v -p codesigning 2>/dev/null |
    grep -cE '^[[:space:]]*[0-9]+\)' || true)
if [ "${IDENTITY_COUNT:-0}" -eq 0 ]; then
    die "no valid code-signing identity found in the keychain; install the Apple Development/Distribution certificate"
fi

VERSION=$(node -p "require('./src-tauri/tauri.conf.json').version" 2>/dev/null || true)
if [ -z "$VERSION" ] || [ "$VERSION" = "undefined" ]; then
    VERSION=$(node -p "require('./package.json').version" 2>/dev/null || true)
fi
[ -n "$VERSION" ] || die "could not determine the application version"

printf '== CrossRate iOS release build ==\n'
printf 'Version: %s\n' "$VERSION"
printf 'Team:    %s\n' "$APPLE_DEVELOPMENT_TEAM"
printf 'Bundle:  %s\n' "$EXPECTED_BUNDLE_ID"
printf 'Signing identities available: %s\n' "$IDENTITY_COUNT"

# --------------------------------------------------------------- build ----

MARKER=$(mktemp "${TMPDIR:-/tmp}/crossrate-ios-build.XXXXXX")
WORK=$(mktemp -d "${TMPDIR:-/tmp}/crossrate-ios-verify.XXXXXX")
trap 'rm -rf "$MARKER" "$WORK"' EXIT

printf '\n==> tauri ios build --target aarch64 --export-method %s\n' "$EXPORT_METHOD"
pnpm exec tauri ios build --target aarch64 --export-method "$EXPORT_METHOD"

BUILD_DIR="$ROOT/src-tauri/gen/apple/build"
[ -d "$BUILD_DIR" ] || die "iOS build directory not found: $BUILD_DIR"

IPA_OUT=""
while IFS= read -r candidate; do
    [ -f "$candidate" ] || continue
    # Never treat a simulator export as a device release.
    case "$candidate" in
        *arm64-sim*|*simulator*|*sim/*) continue ;;
    esac
    if [ -z "$IPA_OUT" ] || [ "$candidate" -nt "$IPA_OUT" ]; then
        IPA_OUT="$candidate"
    fi
done < <(find "$BUILD_DIR" -type f -name '*.ipa' -newer "$MARKER" -print 2>/dev/null)

if [ -z "$IPA_OUT" ]; then
    # Fall back to the newest device IPA if the export reused an existing file.
    while IFS= read -r candidate; do
        [ -f "$candidate" ] || continue
        case "$candidate" in
            *arm64-sim*|*simulator*|*sim/*) continue ;;
        esac
        if [ -z "$IPA_OUT" ] || [ "$candidate" -nt "$IPA_OUT" ]; then
            IPA_OUT="$candidate"
        fi
    done < <(find "$BUILD_DIR" -type f -name '*.ipa' -print 2>/dev/null)
fi

if [ -z "$IPA_OUT" ]; then
    die "no device IPA found under $BUILD_DIR after the build"
fi

printf '\nFound IPA: %s\n' "$IPA_OUT"

# --------------------------------------------------------------- unpack ---

if ! unzip -tq "$IPA_OUT" >/dev/null 2>&1; then
    die "the IPA is not a valid zip archive: $IPA_OUT"
fi

unzip -q "$IPA_OUT" -d "$WORK"
APP_PATH=""
for candidate in "$WORK"/Payload/*.app; do
    if [ -d "$candidate" ]; then
        APP_PATH="$candidate"
        break
    fi
done
if [ -z "$APP_PATH" ]; then
    die "the IPA does not contain Payload/*.app"
fi

printf 'App bundle: %s\n' "$(basename "$APP_PATH")"

# ------------------------------------------------------- codesign checks ---

CODESIGN_OUT=$(codesign -dvvv "$APP_PATH" 2>&1 || true)
AUTHORITY=$(printf '%s\n' "$CODESIGN_OUT" |
    sed -n 's/^Authority=//p' | head -n 1)
SIGNATURE=$(printf '%s\n' "$CODESIGN_OUT" |
    sed -n 's/^Signature=//p' | head -n 1)
TEAM_ID=$(printf '%s\n' "$CODESIGN_OUT" |
    sed -n 's/^TeamIdentifier=//p' | head -n 1)

if codesign --verify --deep --strict "$APP_PATH" >/dev/null 2>&1; then
    pass "codesign verification succeeded"
else
    fail "codesign verification failed"
fi

if [ -n "$AUTHORITY" ] && [ "$SIGNATURE" != "adhoc" ]; then
    pass "Signed by $AUTHORITY"
else
    fail "IPA is not signed by a development/distribution identity (authority='${AUTHORITY}', signature='${SIGNATURE}')"
fi

if [ "$TEAM_ID" = "$APPLE_DEVELOPMENT_TEAM" ]; then
    pass "Signing TeamIdentifier matches APPLE_DEVELOPMENT_TEAM"
else
    fail "Signing TeamIdentifier '${TEAM_ID}' does not match APPLE_DEVELOPMENT_TEAM"
fi

# -------------------------------------------------------- entitlements -----

ENT_PLIST="$WORK/entitlements.plist"
if codesign -d --entitlements :- "$APP_PATH" >"$ENT_PLIST" 2>/dev/null &&
    [ -s "$ENT_PLIST" ]; then
    APS_ENV=$(plutil -extract aps-environment raw -o - "$ENT_PLIST" 2>/dev/null || true)
    APP_ID=$(plutil -extract application-identifier raw -o - "$ENT_PLIST" 2>/dev/null || true)
    ENT_TEAM=$(plutil -extract com.apple.developer.team-identifier raw -o - \
        "$ENT_PLIST" 2>/dev/null || true)

    case "$APS_ENV" in
        development | production)
            pass "aps-environment entitlement is '$APS_ENV'"
            ;;
        "")
            if [ "$REQUIRE_PUSH" = "1" ]; then
                fail "aps-environment entitlement is missing (APNs will not work)"
            else
                printf '[WARN] aps-environment absent; free Personal Team build, ntfy fallback required\n'
            fi
            ;;
        *)
            fail "aps-environment entitlement has unexpected value '$APS_ENV'"
            ;;
    esac

    case "$APP_ID" in
        "$APPLE_DEVELOPMENT_TEAM".*)
            pass "application-identifier is $APP_ID"
            ;;
        "")
            fail "application-identifier entitlement is missing"
            ;;
        *)
            fail "application-identifier '$APP_ID' does not belong to team $APPLE_DEVELOPMENT_TEAM"
            ;;
    esac

    if [ -n "$ENT_TEAM" ] && [ "$ENT_TEAM" != "$APPLE_DEVELOPMENT_TEAM" ]; then
        fail "com.apple.developer.team-identifier '$ENT_TEAM' does not match APPLE_DEVELOPMENT_TEAM"
    elif [ -n "$ENT_TEAM" ]; then
        pass "com.apple.developer.team-identifier matches APPLE_DEVELOPMENT_TEAM"
    fi
else
    fail "could not read the app's code-signing entitlements"
fi

# --------------------------------------------------- provisioning profile ---

PROFILE="$APP_PATH/embedded.mobileprovision"
if [ ! -f "$PROFILE" ]; then
    fail "embedded.mobileprovision is missing; the IPA is not a device-signed release"
else
    PROFILE_PLIST="$WORK/profile.plist"
    if security cms -D -i "$PROFILE" >"$PROFILE_PLIST" 2>/dev/null &&
        [ -s "$PROFILE_PLIST" ]; then
        PROFILE_TEAM=$(plutil -extract TeamIdentifier.0 raw -o - \
            "$PROFILE_PLIST" 2>/dev/null || true)
        PROFILE_EXPIRES=$(plutil -extract ExpirationDate raw -o - \
            "$PROFILE_PLIST" 2>/dev/null || true)
        PROFILE_NAME=$(plutil -extract Name raw -o - \
            "$PROFILE_PLIST" 2>/dev/null || true)

        if [ "$PROFILE_TEAM" = "$APPLE_DEVELOPMENT_TEAM" ]; then
            pass "Provisioning profile team matches APPLE_DEVELOPMENT_TEAM"
        else
            fail "Provisioning profile team '${PROFILE_TEAM}' does not match APPLE_DEVELOPMENT_TEAM"
        fi
        [ -n "$PROFILE_NAME" ] && info "Provisioning profile: $PROFILE_NAME"
        [ -n "$PROFILE_EXPIRES" ] && info "Provisioning profile expires: $PROFILE_EXPIRES"
    else
        fail "could not decode embedded.mobileprovision"
    fi
fi

BUNDLE_ID=$(plutil -extract CFBundleIdentifier raw -o - \
    "$APP_PATH/Info.plist" 2>/dev/null || true)
if [ "$BUNDLE_ID" = "$EXPECTED_BUNDLE_ID" ]; then
    pass "Bundle identifier is $BUNDLE_ID"
elif [ -z "$BUNDLE_ID" ]; then
    fail "could not read CFBundleIdentifier from the app"
else
    fail "Bundle identifier is $BUNDLE_ID (expected $EXPECTED_BUNDLE_ID)"
fi

# -------------------------------------------------------------- publish ----

if [ "$FAIL_COUNT" -ne 0 ]; then
    print_summary
    printf '\nRefusing to publish an unsigned or unverifiable IPA.\n'
    exit 1
fi

mkdir -p "$ARTIFACTS_DIR"
DEST="$ARTIFACTS_DIR/CrossRate-${VERSION}-ios.ipa"
cp "$IPA_OUT" "$DEST"
IPA_HASH=$(sha256_of "$DEST") || die "failed to compute SHA-256 of $DEST"
regenerate_sums "$ARTIFACTS_DIR"

info "Published: $DEST"
info "SHA-256:   $IPA_HASH"
info "Updated:   $ARTIFACTS_DIR/SHA256SUMS"

print_summary
printf '\niOS release build complete.\n'
