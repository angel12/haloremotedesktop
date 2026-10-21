#!/bin/sh
set -e
cd "$(dirname "$0")"
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
(cd ../rust && cargo build --release -q --target aarch64-apple-darwin)
mkdir -p build
swiftc -O -swift-version 5 -parse-as-library -import-objc-header halo_fb.h Spike.swift \
  ../rust/target/aarch64-apple-darwin/release/libhalo_fb_spike.a -o build/spike-mac
