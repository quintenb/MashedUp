#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR="$ROOT_DIR/app"
TARGET_TRIPLE="aarch64-apple-darwin"
BUNDLE_ROOT="$ROOT_DIR/target/$TARGET_TRIPLE/release/bundle"
APP_PATH="$BUNDLE_ROOT/macos/MashedUp.app"
DMG_DIR="$BUNDLE_ROOT/dmg"
ENTITLEMENTS="$APP_DIR/src-tauri/entitlements.plist"

"$ROOT_DIR/scripts/prepare-dmg-resources.sh"

cd "$APP_DIR"
pnpm tauri build \
  --target "$TARGET_TRIPLE" \
  --bundles app \
  --config src-tauri/tauri.dmg.conf.json \
  "$@"

if [[ ! -d "$APP_PATH" ]]; then
  echo "ERROR: Expected app bundle not found at $APP_PATH" >&2
  exit 1
fi

# Apply a clean ad-hoc signature with AU/VST3 entitlements when no Developer ID identity is set
if [[ -z "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  echo "Applying ad-hoc signature with entitlements to $APP_PATH..."
  codesign --force --sign - --entitlements "$ENTITLEMENTS" "$APP_PATH"
fi

codesign --verify --deep --strict --verbose=2 "$APP_PATH"

VERSION="$(node -p "require('$APP_DIR/src-tauri/tauri.conf.json').version")"
DMG_NAME="MashedUp_${VERSION}_aarch64.dmg"
DMG_PATH="$DMG_DIR/$DMG_NAME"

mkdir -p "$DMG_DIR"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

echo "Staging DMG contents..."
ditto "$APP_PATH" "$STAGE_DIR/MashedUp.app"
ln -s /Applications "$STAGE_DIR/Applications"

rm -f "$DMG_PATH"
echo "Creating compressed DMG at $DMG_PATH..."
hdiutil create \
  -volname "MashedUp" \
  -srcfolder "$STAGE_DIR" \
  -ov \
  -format UDZO \
  -imagekey zlib-level=9 \
  "$DMG_PATH"

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  echo "Signing DMG with $APPLE_SIGNING_IDENTITY..."
  codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$DMG_PATH"
fi

echo "Verifying DMG integrity..."
hdiutil verify "$DMG_PATH"

echo ""
echo "Built DMG successfully:"
ls -lh "$DMG_PATH"
shasum -a 256 "$DMG_PATH"
