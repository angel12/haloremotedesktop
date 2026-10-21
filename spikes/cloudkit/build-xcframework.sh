#!/bin/zsh
# Builds HaloSyncSpike.xcframework (iOS device, iOS sim, macOS universal) and the Swift bindings.
set -euo pipefail
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
here=${0:A:h}
cd $here/rust
lib=libhalo_sync_spike.a
for t in aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --release --target $t --lib
done
cargo build --release --lib
out=$here/build; rm -rf $out; mkdir -p $out/headers $out/macos
cargo run -q --bin uniffi-bindgen -- generate --library target/release/libhalo_sync_spike.dylib \
  --language swift --out-dir $out/gen
cp $out/gen/*.h $out/headers/
# Name the modulemap module.modulemap so Xcode finds it inside the xcframework.
cp $out/gen/halo_sync_spikeFFI.modulemap $out/headers/module.modulemap
lipo -create target/aarch64-apple-darwin/release/$lib target/x86_64-apple-darwin/release/$lib -output $out/macos/$lib
xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/$lib -headers $out/headers \
  -library target/aarch64-apple-ios-sim/release/$lib -headers $out/headers \
  -library $out/macos/$lib -headers $out/headers \
  -output $out/HaloSyncSpike.xcframework
mkdir -p $here/app/Generated
cp $out/gen/halo_sync_spike.swift $here/app/Generated/
echo "built $out/HaloSyncSpike.xcframework"
