#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
APPLE_DIR="$ROOT_DIR/apple"
DERIVED="$APPLE_DIR/build/DerivedData-iOS"
OUT_IPA="${1:-/Users/rui/Desktop/RCS.ipa}"

cd "$ROOT_DIR"

echo "==> [1/4] Ensuring Rust iOS target (aarch64-apple-ios)..."
if ! rustup target list --installed | grep -qx "aarch64-apple-ios"; then
  export RUSTUP_DIST_SERVER="https://mirrors.ustc.edu.cn/rust-static"
  export RUSTUP_UPDATE_ROOT="https://mirrors.ustc.edu.cn/rust-static/rustup"
  rustup target add aarch64-apple-ios
fi

echo "==> [2/4] Building unified Web UI + RcsFFI.xcframework (macOS + iOS)..."
(cd "$ROOT_DIR/ui" && npm run build)
./apple/scripts/build-xcframework.sh

echo "==> [3/4] Generating Xcode project and building RCSiOS (Release, iphoneos arm64)..."
cd "$APPLE_DIR"
xcodegen generate
cd "$ROOT_DIR"

rm -rf "$DERIVED"
xcodebuild \
  -project "$APPLE_DIR/RCS.xcodeproj" \
  -scheme RCSiOS \
  -sdk iphoneos \
  -arch arm64 \
  -configuration Release \
  -derivedDataPath "$DERIVED" \
  CODE_SIGNING_ALLOWED=NO \
  CODE_SIGNING_REQUIRED=NO \
  CODE_SIGN_IDENTITY="" \
  build

APP_PATH="$DERIVED/Build/Products/Release-iphoneos/RCS.app"
if [ ! -d "$APP_PATH" ]; then
  echo "ERROR: Built RCS.app not found at $APP_PATH"
  exit 1
fi

echo "==> [4/4] Packaging unsigned IPA for SideStore / AltStore / Sideloadly..."
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT
mkdir -p "$STAGE_DIR/Payload"
cp -R "$APP_PATH" "$STAGE_DIR/Payload/RCS.app"
mkdir -p "$(dirname "$OUT_IPA")"
rm -f "$OUT_IPA"
(cd "$STAGE_DIR" && zip -qry "$OUT_IPA" Payload)

ls -lh "$OUT_IPA"
echo "==> RCS_IPA_BUILD_SUCCESS: $OUT_IPA"
