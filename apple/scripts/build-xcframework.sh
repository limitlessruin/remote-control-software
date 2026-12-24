#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
APPLE_DIR="$ROOT_DIR/apple"
OUT_SWIFT="$APPLE_DIR/Sources/RcsFFI"
OUT_HEADERS="$APPLE_DIR/GeneratedHeaders"
OUT_XCFRAMEWORK="$APPLE_DIR/Frameworks/RcsFFI.xcframework"

cd "$ROOT_DIR"

echo "==> Building rcs-ffi for macOS host architecture..."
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

if rustup target list --installed | grep -q "aarch64-apple-ios"; then
  echo "==> Building aarch64-apple-ios..."
  cargo build --release -p rcs-ffi --target aarch64-apple-ios
  ARGS+=(-library "$ROOT_DIR/target/aarch64-apple-ios/release/librcs_ffi.a" -headers "$OUT_HEADERS")
fi

if rustup target list --installed | grep -q "aarch64-apple-ios-sim"; then
  echo "==> Building aarch64-apple-ios-sim..."
  cargo build --release -p rcs-ffi --target aarch64-apple-ios-sim
  ARGS+=(-library "$ROOT_DIR/target/aarch64-apple-ios-sim/release/librcs_ffi.a" -headers "$OUT_HEADERS")
fi

xcodebuild -create-xcframework "${ARGS[@]}" -output "$OUT_XCFRAMEWORK"
echo "==> Done! XCFramework created at $OUT_XCFRAMEWORK"
