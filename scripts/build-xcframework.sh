#!/bin/zsh
# Builds HaloCore.xcframework and the UniFFI Swift bindings for the app.
set -euo pipefail
[[ -d /opt/homebrew/opt/rustup/bin ]] && export PATH=/opt/homebrew/opt/rustup/bin:$PATH
root=${0:A:h:h}
cd $root
export IPHONEOS_DEPLOYMENT_TARGET=26.0
export MACOSX_DEPLOYMENT_TARGET=26.0
lib=libhalo_ffi.a
# Local builds and archives always use Cargo and all four targets. Hosted
# runners restore each slice independently into a clean, job-local directory.
host=$(rustc -vV | awk '/^host:/ {print $2}')
all=(aarch64-apple-ios-sim aarch64-apple-darwin aarch64-apple-ios x86_64-apple-darwin)
targets=($all)
if [[ $# -gt 0 ]]; then
  targets=(${@:2})
  if [[ $1 != --ci || ${#targets} == 0 || -n ${targets:|all} ]]; then
    echo "usage: $0 [--ci target...]" >&2
    exit 2
  fi
fi
native=$root/build/native
if [[ $# == 0 ]]; then
  native=$root/target/xcframework-local
  rm -rf "$native"
fi
missing=()
for triple in $targets; do
  if [[ ! -f $native/$triple/$lib ]]; then
    missing+=(--target $triple)
  fi
done
if (( ${#missing} )); then
  cargo build --locked --release -p halo-ffi --lib $missing
  for triple in $targets; do
    if [[ ! -f $native/$triple/$lib ]]; then
      mkdir -p $native/$triple
      cp target/$triple/release/$lib $native/$triple/
    fi
  done
fi
# Bindings travel with the first slice. The generator only reads the library's metadata,
# so it needn't match the target; a debug one avoids a second release build for the host.
gen=$native/$targets[1]/gen
if [[ ! -f $gen/halo_ffi.swift ]]; then
  mkdir -p $gen
  profile=()
  if (( ${targets[(Ie)$host]} )); then profile=(--release --target "$host"); fi
  cargo run --locked $profile -q -p halo-ffi --bin uniffi-bindgen -- generate \
    --library target/$targets[1]/release/libhalo_ffi.dylib --language swift --out-dir $gen
fi
out=$root/target/xcframework
# Assemble in a staging folder and swap outputs in only when they differ: a fresh copy of
# identical files would still make Xcode recompile everything that imports them.
stage=$root/target/xcframework-stage
rm -rf $stage
mkdir -p $stage/headers $stage/macos
cp $gen/halo_ffiFFI.h $stage/headers/
# Xcode looks for module.modulemap inside each slice's Headers.
cp $gen/halo_ffiFFI.modulemap $stage/headers/module.modulemap
# The framebuffer's C interface (crates/ffi/src/fb.rs) joins the same module.
cp crates/ffi/include/halo_fb.h $stage/headers/
perl -0pi -e 's/(header "halo_ffiFFI.h"\n)/$1    header "halo_fb.h"\n/' $stage/headers/module.modulemap
grep -q 'header "halo_fb.h"' $stage/headers/module.modulemap || { echo "halo_fb.h missing from the modulemap"; exit 1; }
libs=()
mac=()
for triple in $targets; do
  case $triple in
    *-darwin) mac+=($native/$triple/$lib) ;;
    *) libs+=($native/$triple/$lib) ;;
  esac
done
if (( ${#mac} )); then
  lipo -create $mac -output $stage/macos/$lib
  libs+=($stage/macos/$lib)
fi
mkdir -p $out $root/app/Generated
sum=$(cat $libs $stage/headers/* | shasum -a 256 | cut -d' ' -f1)
if [[ -d $out/HaloCore.xcframework && $(cat $out/inputs.sha256 2>/dev/null) == $sum ]]; then
  echo "HaloCore.xcframework unchanged"
else
  rm -rf $out/HaloCore.xcframework
  inputs=()
  for library in $libs; do
    inputs+=(-library $library -headers $stage/headers)
  done
  xcodebuild -create-xcframework $inputs -output $out/HaloCore.xcframework
  echo $sum > $out/inputs.sha256
fi
cmp -s $gen/halo_ffi.swift $root/app/Generated/halo_ffi.swift \
  || cp $gen/halo_ffi.swift $root/app/Generated/
rm -rf $stage
if [[ $# == 0 ]]; then rm -rf "$native"; fi
echo "built $out/HaloCore.xcframework"
