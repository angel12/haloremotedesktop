#!/bin/zsh
# Builds HaloCore.xcframework and the UniFFI Swift bindings for the app.
set -euo pipefail
[[ -d /opt/homebrew/opt/rustup/bin ]] && export PATH=/opt/homebrew/opt/rustup/bin:$PATH
root=${0:A:h:h}
cd $root
export IPHONEOS_DEPLOYMENT_TARGET=26.0
export MACOSX_DEPLOYMENT_TARGET=26.0
lib=libhalo_ffi.a
for t in aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --locked --release -p halo-ffi --lib --target $t
done
# Host build: its dylib carries the UniFFI metadata the bindgen reads.
cargo build --locked --release -p halo-ffi --lib
out=$root/target/xcframework
rm -rf $out
mkdir -p $out/headers $out/macos $out/gen
cargo run --locked --release -q -p halo-ffi --bin uniffi-bindgen -- generate \
  --library target/release/libhalo_ffi.dylib --language swift --out-dir $out/gen
cp $out/gen/halo_ffiFFI.h $out/headers/
# Xcode looks for module.modulemap inside each slice's Headers.
cp $out/gen/halo_ffiFFI.modulemap $out/headers/module.modulemap
lipo -create target/aarch64-apple-darwin/release/$lib target/x86_64-apple-darwin/release/$lib \
  -output $out/macos/$lib
xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/$lib -headers $out/headers \
  -library target/aarch64-apple-ios-sim/release/$lib -headers $out/headers \
  -library $out/macos/$lib -headers $out/headers \
  -output $out/HaloCore.xcframework
mkdir -p $root/app/Generated
cp $out/gen/halo_ffi.swift $root/app/Generated/
echo "built $out/HaloCore.xcframework"
