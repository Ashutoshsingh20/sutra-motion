#!/usr/bin/env bash
# Build, sign and (optionally) notarize the macOS release artifacts:
#
#   $DIST/sutra-motion-<version>-macos-<arch>.dmg       Sutra Motion.app on a drag-to-Applications DMG
#   $DIST/sutra-motion-cli-<version>-macos-<arch>.zip   the headless CLI, for use without the app
#
# The app also carries the CLI matching it, at Contents/MacOS/sutra-motion-cli (see below).
#
# Usage: packaging/macos/package.sh [--arch aarch64|x86_64|universal] [--skip-build]
#
# Only aarch64 (Apple silicon, the default) is supported so far. --skip-build packages the binaries
# that are in the target directory already. DIST, CARGO_TARGET_DIR and the repository's own path may
# contain spaces.
#
# Signing (env):
#   MACOS_SIGN_IDENTITY   codesign identity (name or SHA-1). Default "-" = ad-hoc: for this Mac only,
#                         Gatekeeper rejects the result on other Macs. The keychain is never searched
#                         for an identity: a real one is used only when this names it.
#   MACOS_KEYCHAIN        keychain holding the identity (optional)
# Notarization (env; all three needed, and a real identity):
#   APPLE_ID, APPLE_PASSWORD (app-specific password), APPLE_TEAM_ID
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
HERE="$ROOT/packaging/macos"

ARCH=aarch64
SKIP_BUILD=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) ARCH="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    -h | --help) sed -n '2,21p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$ARCH" in
  universal) TARGETS=(aarch64-apple-darwin x86_64-apple-darwin) ;;
  aarch64) TARGETS=(aarch64-apple-darwin) ;;
  x86_64) TARGETS=(x86_64-apple-darwin) ;;
  *) echo "unknown --arch $ARCH" >&2; exit 2 ;;
esac

# Keep in sync with LSMinimumSystemVersion in Info.plist.in.
export MACOSX_DEPLOYMENT_TARGET=14.0
# The names people see, and the ones cargo gives the programs.
APP_NAME="Sutra Motion"
CLI_NAME="sutra-motion-cli"
# Runs other makers' plug-ins (docs/vst3.md); the app looks for it under this name beside itself.
HOST_NAME="Sutra Motion Plug-in Host"
FILE_NAME="sutra-motion"
IDENTITY="${MACOS_SIGN_IDENTITY:--}"
SHORT_VERSION="${VERSION%%-*}"
WORK="$CARGO_TARGET_DIR/macos-package"
APP="$WORK/$APP_NAME.app"
DMG="$DIST/$FILE_NAME-$VERSION-macos-$ARCH.dmg"
CLI_ZIP="$DIST/$CLI_NAME-$VERSION-macos-$ARCH.zip"

NOTARIZE=0
if [[ "$IDENTITY" = "-" ]]; then
  warn "macOS: ad-hoc signing (no MACOS_SIGN_IDENTITY); artifacts are not notarized"
elif [[ -n "${APPLE_ID:-}" ]] && [[ -n "${APPLE_PASSWORD:-}" ]] && [[ -n "${APPLE_TEAM_ID:-}" ]]; then
  NOTARIZE=1
else
  warn "macOS: APPLE_ID / APPLE_PASSWORD / APPLE_TEAM_ID incomplete; signed but not notarized"
fi

echo "==> $APP_NAME $VERSION for macOS ($ARCH), identity: $IDENTITY, notarize: $NOTARIZE"

# ---- build -------------------------------------------------------------------------------------
# On an Apple silicon Mac the default build has no --target, so it shares its output with ordinary
# release builds (`cargo build --release`) instead of compiling everything a second time.
NATIVE=0
if [[ "$ARCH" = aarch64 && "$(uname -m)" = arm64 ]]; then NATIVE=1; fi
if [[ "$SKIP_BUILD" = 0 ]]; then
  args=()
  if [[ "$NATIVE" = 0 ]]; then
    for t in "${TARGETS[@]}"; do args+=(--target "$t"); done
  fi
  # Packages include Kokoro natural voices (downloaded when the user asks for them).
  (cd "$ROOT" && cargo build --release --locked -p filmcraft -p filmcraft-cli --features filmcraft/neural-voices ${args[@]+"${args[@]}"})
fi

# Where cargo put program $2 for target $1.
built() {
  if [[ "$NATIVE" = 1 ]]; then echo "$CARGO_TARGET_DIR/release/$2"; else echo "$CARGO_TARGET_DIR/$1/release/$2"; fi
}

rm -rf "$WORK"
mkdir -p "$WORK/bin"
case "$ARCH" in
  universal) want_archs="arm64 x86_64" ;;
  aarch64)   want_archs="arm64" ;;
  x86_64)    want_archs="x86_64" ;;
esac
for bin in filmcraft filmcraft-cli filmcraft-plugin-host; do
  inputs=()
  for t in "${TARGETS[@]}"; do inputs+=("$(built "$t" "$bin")"); done
  for input in "${inputs[@]}"; do
    if [[ ! -x "$input" ]]; then
      echo "error: $input is not there; run without --skip-build, or build -p filmcraft -p filmcraft-cli first" >&2
      exit 1
    fi
  done
  if [[ "${#inputs[@]}" -eq 1 ]]; then
    cp "${inputs[0]}" "$WORK/bin/$bin"
  else
    lipo -create -output "$WORK/bin/$bin" "${inputs[@]}"
  fi
  lipo_info="$(lipo -info "$WORK/bin/$bin")"
  echo "$lipo_info"
  have_archs="$(lipo -archs "$WORK/bin/$bin" | tr ' ' '\n' | awk 'NF' | sort | paste -sd ' ' -)"
  if [[ "$have_archs" != "$want_archs" ]]; then
    echo "error: $bin architectures mismatch (want: $want_archs, has: $have_archs)" >&2
    exit 1
  fi
  if [[ "$ARCH" != universal && "$lipo_info" != "Non-fat file:"* ]]; then
    echo "error: $bin must be a thin Mach-O for $ARCH, got: $lipo_info" >&2
    exit 1
  fi
done

# ---- signing helpers ---------------------------------------------------------------------------
sign() {
  # Hardened runtime + secure timestamp for a real identity; ad-hoc can't be timestamped.
  local ts=(--timestamp)
  [[ "$IDENTITY" = "-" ]] && ts=(--timestamp=none)
  local kc=()
  [[ -n "${MACOS_KEYCHAIN:-}" ]] && kc=(--keychain "$MACOS_KEYCHAIN")
  codesign --force --sign "$IDENTITY" ${kc[@]+"${kc[@]}"} "${ts[@]}" "$@"
}

# `stapler staple` and `stapler validate` both fetch the ticket from Apple's CloudKit, and a dropped
# connection there (NSURLErrorDomain -1005, "Error 68") fails them although notarization worked.
# Both are idempotent, so retry with a pause; a missing or bad ticket still fails every try.
stapler_retry() {
  local try
  for try in 1 2 3 4; do
    xcrun stapler "$1" "$2" && return 0
    [[ "$try" = 4 ]] && break
    echo "stapler $1 failed (try $try of 4); retrying in $((try * 20)) s" >&2
    sleep $((try * 20))
  done
  echo "error: stapler $1 $(basename "$2") failed 4 times" >&2
  exit 1
}

notarize() {
  local file="$1" out id status
  echo "==> notarizing $(basename "$file") (this can take a few minutes)"
  out="$(xcrun notarytool submit "$file" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" \
    --team-id "$APPLE_TEAM_ID" --wait --timeout 1h --output-format json)" || true
  echo "$out"
  id="$(printf '%s' "$out" | plutil -extract id raw -o - - 2>/dev/null || true)"
  status="$(printf '%s' "$out" | plutil -extract status raw -o - - 2>/dev/null || true)"
  if [[ "$status" != "Accepted" ]]; then
    if [[ -n "$id" ]]; then
      xcrun notarytool log "$id" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" || true
    fi
    echo "error: notarization of $(basename "$file") failed (status: ${status:-unknown})" >&2
    exit 1
  fi
}

# ---- Sutra Motion.app -------------------------------------------------------------------------
echo "==> assembling $APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
# The executable carries the display name (CFBundleExecutable), so the menu bar, the Dock and the
# permission prompts show it.
cp "$WORK/bin/filmcraft" "$APP/Contents/MacOS/$APP_NAME"
# The CLI rides along, so an agent always has the one matching this app; from there `mcp` can open
# this app (`open -a`) when Settings > AI Integrations > When Sutra Motion Is Closed says to.
cp "$WORK/bin/filmcraft-cli" "$APP/Contents/MacOS/$CLI_NAME"
cp "$WORK/bin/filmcraft-plugin-host" "$APP/Contents/MacOS/$HOST_NAME"
cp "$ROOT/assets/app-icon/sutra-motion.icns" "$APP/Contents/Resources/SutraMotion.icns"
# The licences ask for their text and the copyright notices to go with every copy.
for f in LICENSE-MIT LICENSE-APACHE NOTICE ATTRIBUTION.md; do cp "$ROOT/$f" "$APP/Contents/Resources/"; done
sed -e "s/@VERSION@/$VERSION/g" -e "s/@SHORT_VERSION@/$SHORT_VERSION/g" \
  -e "s/@BUILD_SHA@/${FILMCRAFT_BUILD_SHA:-unknown}/g" \
  "$HERE/Info.plist.in" >"$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"
printf 'APPL????' >"$APP/Contents/PkgInfo"
# licences of the embedded craft-fonts fonts (builds with CRAFT_FONTS_DIR)
copy_font_licences "$APP/Contents/Resources"

# Sign inside-out: nested code first, then the bundle itself (no --deep on the final signature).
# The nested code is the main executable, the CLI and the plug-in helper; frameworks would be signed here too.
# Only the helper may load code that is not ours, and it has none of the app's other rights.
sign --options runtime --entitlements "$HERE/plugin-host.entitlements" "$APP/Contents/MacOS/$HOST_NAME"
# The CLI gets the hardened runtime without the app's entitlements (microphone, camera): it records
# nothing. A CLI that records would need entitlements.plist here too.
sign --options runtime "$APP/Contents/MacOS/$CLI_NAME"
sign --options runtime --entitlements "$HERE/entitlements.plist" "$APP/Contents/MacOS/$APP_NAME"
sign --options runtime --entitlements "$HERE/entitlements.plist" "$APP"
codesign --verify --strict --deep --verbose=2 "$APP"

if [[ "$NOTARIZE" = 1 ]]; then
  ditto -c -k --keepParent "$APP" "$WORK/$FILE_NAME-notarize.zip"
  notarize "$WORK/$FILE_NAME-notarize.zip"
  stapler_retry staple "$APP"
  stapler_retry validate "$APP"
  spctl --assess --type execute -vvv "$APP"
fi

# ---- DMG ---------------------------------------------------------------------------------------
echo "==> building $DMG"
STAGE="$WORK/dmg"
mkdir -p "$STAGE"
ditto "$APP" "$STAGE/$APP_NAME.app"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
# Not `hdiutil makehybrid`: it puts Finder information on every file, and the app's signature then
# fails strict checking inside the image.
hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -fs HFS+ -format UDZO -imagekey zlib-level=9 "$DMG"
# What people get is the copy in the image, so check that one.
MOUNT="$WORK/mount"
mkdir -p "$MOUNT"
if hdiutil attach -quiet -readonly -nobrowse -mountpoint "$MOUNT" "$DMG"; then
  image_ok=1
  codesign --verify --strict --deep --verbose=2 "$MOUNT/$APP_NAME.app" || image_ok=0
  hdiutil detach -quiet "$MOUNT" || warn "macOS: could not detach $MOUNT"
  if [[ "$image_ok" = 0 ]]; then
    echo "error: the app inside $(basename "$DMG") fails signature checking" >&2
    exit 1
  fi
else
  warn "macOS: could not open $(basename "$DMG") here, so the app inside it was not checked"
fi
sign "$DMG"
codesign --verify --strict --verbose=2 "$DMG"
if [[ "$NOTARIZE" = 1 ]]; then
  notarize "$DMG"
  stapler_retry staple "$DMG"
  stapler_retry validate "$DMG"
  spctl --assess --type open --context context:primary-signature -vvv "$DMG"
fi

# ---- CLI ---------------------------------------------------------------------------------------
echo "==> building $CLI_ZIP"
CLI_DIR="$WORK/$CLI_NAME-$VERSION-macos-$ARCH"
mkdir -p "$CLI_DIR"
cp "$WORK/bin/filmcraft-cli" "$CLI_DIR/$CLI_NAME"
copy_docs "$CLI_DIR"
sign --options runtime "$CLI_DIR/$CLI_NAME"
codesign --verify --strict --verbose=2 "$CLI_DIR/$CLI_NAME"
rm -f "$CLI_ZIP"
ditto -c -k --keepParent "$CLI_DIR" "$CLI_ZIP"
# A bare Mach-O can't carry a stapled ticket; Gatekeeper looks the notarization up online.
if [[ "$NOTARIZE" = 1 ]]; then notarize "$CLI_ZIP"; fi
# The same CLI also ships inside the app; this zip is for using it without the app.

# Smoke-test both signed copies: the one inside the app and the standalone one. Each runs where
# this host can: natively when the build's architecture matches (or is universal), through Rosetta
# for an Intel build on Apple silicon, and otherwise it is skipped with a warning, so a
# cross-architecture build doesn't fail after it is packaged. The slice check above has already
# verified each binary's architectures, whether or not it can run here.
smoke_cli() {
  local cli="$1" host
  host="$(uname -m)"
  if [[ "$ARCH" = universal || ( "$ARCH" = aarch64 && "$host" = arm64 ) || ( "$ARCH" = x86_64 && "$host" = x86_64 ) ]]; then
    "$cli" --version
  elif [[ "$ARCH" = x86_64 ]] && arch -x86_64 /usr/bin/true 2>/dev/null; then
    arch -x86_64 "$cli" --version
  elif [[ "$ARCH" = x86_64 ]]; then
    warn "macOS: skipped $cli --version (cannot execute $ARCH binary on $host host without Rosetta)"
  else
    warn "macOS: skipped $cli --version (cannot execute $ARCH binary on $host host)"
  fi
}
smoke_cli "$APP/Contents/MacOS/$CLI_NAME"
smoke_cli "$CLI_DIR/$CLI_NAME"
echo "==> done"
ls -lh "$DMG" "$CLI_ZIP"
