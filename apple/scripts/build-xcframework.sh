#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
APPLE_DIR="$ROOT_DIR/apple"
OUT_SWIFT="$APPLE_DIR/Sources/RcsFFI"
OUT_HEADERS="$APPLE_DIR/GeneratedHeaders"
OUT_XCFRAMEWORK="$APPLE_DIR/Frameworks/RcsFFI.xcframework"

cd "$ROOT_DIR"

echo "==> Building rcs-ffi for macOS host architecture..."
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-17.0}"
# Avoid stripping proc-macro dylib metadata on newer Xcode toolchains
export CARGO_PROFILE_RELEASE_STRIP="${CARGO_PROFILE_RELEASE_STRIP:-none}"
cargo build --release -p rcs-ffi

HOST_DYLIB="$ROOT_DIR/target/release/librcs_ffi.dylib"
HOST_STATICLIB="$ROOT_DIR/target/release/librcs_ffi.a"

mkdir -p "$OUT_SWIFT" "$OUT_HEADERS" "$APPLE_DIR/Frameworks"

echo "==> Generating UniFFI Swift bindings..."
cargo run --release -p rcs-ffi --bin uniffi-bindgen -- \
  generate --library "$HOST_DYLIB" \
  --language swift \
  --out-dir "$OUT_SWIFT"

mv "$OUT_SWIFT"/*.h "$OUT_HEADERS/" 2>/dev/null || true
if [ -f "$OUT_SWIFT/rcs_ffiFFI.modulemap" ]; then
  mv "$OUT_SWIFT/rcs_ffiFFI.modulemap" "$OUT_HEADERS/module.modulemap"
fi

echo "==> Building XCFramework (macOS + optional iOS targets if installed)..."
rm -rf "$OUT_XCFRAMEWORK"

ARGS=(-library "$HOST_STATICLIB" -headers "$OUT_HEADERS")
INSTALLED_TARGETS="$(rustup target list --installed)"

if printf '%s\n' "$INSTALLED_TARGETS" | grep -qx "aarch64-apple-ios"; then
  echo "==> Building aarch64-apple-ios..."
  cargo build --release -p rcs-ffi --target aarch64-apple-ios
  ARGS+=(-library "$ROOT_DIR/target/aarch64-apple-ios/release/librcs_ffi.a" -headers "$OUT_HEADERS")
fi

HAS_IOS_SIM_ARM64=0
HAS_IOS_SIM_X86_64=0
if printf '%s\n' "$INSTALLED_TARGETS" | grep -qx "aarch64-apple-ios-sim"; then
  HAS_IOS_SIM_ARM64=1
fi
if printf '%s\n' "$INSTALLED_TARGETS" | grep -qx "x86_64-apple-ios"; then
  HAS_IOS_SIM_X86_64=1
fi

if [ "$HAS_IOS_SIM_ARM64" -eq 1 ] && [ "$HAS_IOS_SIM_X86_64" -eq 1 ]; then
  echo "==> Building universal iOS Simulator static library (arm64 + x86_64)..."
  cargo build --release -p rcs-ffi --target aarch64-apple-ios-sim
  cargo build --release -p rcs-ffi --target x86_64-apple-ios
  SIM_FAT_DIR="$ROOT_DIR/target/ios-sim-universal/release"
  mkdir -p "$SIM_FAT_DIR"
  lipo -create \
    "$ROOT_DIR/target/aarch64-apple-ios-sim/release/librcs_ffi.a" \
    "$ROOT_DIR/target/x86_64-apple-ios/release/librcs_ffi.a" \
    -output "$SIM_FAT_DIR/librcs_ffi.a"
  ARGS+=(-library "$SIM_FAT_DIR/librcs_ffi.a" -headers "$OUT_HEADERS")
elif [ "$HAS_IOS_SIM_ARM64" -eq 1 ]; then
  echo "==> Building aarch64-apple-ios-sim..."
  cargo build --release -p rcs-ffi --target aarch64-apple-ios-sim
  ARGS+=(-library "$ROOT_DIR/target/aarch64-apple-ios-sim/release/librcs_ffi.a" -headers "$OUT_HEADERS")
elif [ "$HAS_IOS_SIM_X86_64" -eq 1 ]; then
  echo "==> Building x86_64-apple-ios..."
  cargo build --release -p rcs-ffi --target x86_64-apple-ios
  ARGS+=(-library "$ROOT_DIR/target/x86_64-apple-ios/release/librcs_ffi.a" -headers "$OUT_HEADERS")
fi

xcodebuild -create-xcframework "${ARGS[@]}" -output "$OUT_XCFRAMEWORK"
echo "==> Done! XCFramework created at $OUT_XCFRAMEWORK"
