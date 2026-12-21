#!/bin/zsh
# Builds HaloCore.xcframework and the UniFFI Swift bindings for the app.
set -euo pipefail
[[ -d /opt/homebrew/opt/rustup/bin ]] && export PATH=/opt/homebrew/opt/rustup/bin:$PATH
root=${0:A:h:h}
cd $root
export IPHONEOS_DEPLOYMENT_TARGET=26.0
export MACOSX_DEPLOYMENT_TARGET=26.0
lib=libhalo_ffi.a
# One invocation for all targets, so cargo builds them side by side.
cargo build --locked --release -p halo-ffi --lib \
  --target aarch64-apple-ios --target aarch64-apple-ios-sim \
  --target aarch64-apple-darwin --target x86_64-apple-darwin
# Both Mac architectures were just built. Use the native slice's dylib for
# UniFFI instead of compiling the whole dependency tree a fifth time.
host=$(rustc -vV | awk '/^host:/ {print $2}')
out=$root/target/xcframework
# Assemble in a staging folder and swap outputs in only when they differ: a fresh copy of
# identical files would still make Xcode recompile everything that imports them.
stage=$root/target/xcframework-stage
rm -rf $stage
mkdir -p $stage/headers $stage/macos $stage/gen
cargo run --locked --release --target "$host" -q -p halo-ffi --bin uniffi-bindgen -- generate \
  --library target/$host/release/libhalo_ffi.dylib --language swift --out-dir $stage/gen
cp $stage/gen/halo_ffiFFI.h $stage/headers/
# Xcode looks for module.modulemap inside each slice's Headers.
cp $stage/gen/halo_ffiFFI.modulemap $stage/headers/module.modulemap
# The framebuffer's C interface (crates/ffi/src/fb.rs) joins the same module.
cp crates/ffi/include/halo_fb.h $stage/headers/
perl -0pi -e 's/(header "halo_ffiFFI.h"\n)/$1    header "halo_fb.h"\n/' $stage/headers/module.modulemap
grep -q 'header "halo_fb.h"' $stage/headers/module.modulemap || { echo "halo_fb.h missing from the modulemap"; exit 1; }
lipo -create target/aarch64-apple-darwin/release/$lib target/x86_64-apple-darwin/release/$lib \
  -output $stage/macos/$lib
mkdir -p $out $root/app/Generated
# Compared by its inputs: -create-xcframework lists the slices in a different order each time.
sum=$(cat target/aarch64-apple-ios/release/$lib target/aarch64-apple-ios-sim/release/$lib \
  $stage/macos/$lib $stage/headers/* | shasum -a 256 | cut -d' ' -f1)
if [[ -d $out/HaloCore.xcframework && $(cat $out/inputs.sha256 2>/dev/null) == $sum ]]; then
  echo "HaloCore.xcframework unchanged"
else
  rm -rf $out/HaloCore.xcframework
  xcodebuild -create-xcframework \
    -library target/aarch64-apple-ios/release/$lib -headers $stage/headers \
    -library target/aarch64-apple-ios-sim/release/$lib -headers $stage/headers \
    -library $stage/macos/$lib -headers $stage/headers \
    -output $out/HaloCore.xcframework
  echo $sum > $out/inputs.sha256
fi
cmp -s $stage/gen/halo_ffi.swift $root/app/Generated/halo_ffi.swift \
  || cp $stage/gen/halo_ffi.swift $root/app/Generated/
rm -rf $stage
echo "built $out/HaloCore.xcframework"
