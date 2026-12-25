#!/usr/bin/env bash
# Run after the framework and test servers are built. The Rust tests use
# in-process servers. Only Xcode talks to the fixed ports used by the UI suite.
set -euo pipefail

(
  # The FFI tests exceed macOS's default soft limit of 256 descriptors.
  ulimit -n 4096
  cargo clippy --locked -p halo-h264 --all-targets -- -D warnings
  cargo test --locked -p halo-h264 -p halo-session -p halo-ffi -p halo-proto-pikvm
) &
rust=$!

# Always join both suites before the simulator can use the servers.
mac_status=0
xcodebuild test -project app/Halo.xcodeproj -scheme Halo \
  -destination 'platform=macOS' -only-testing:HaloTests \
  -derivedDataPath "$HALO_DERIVED" -skipPackagePluginValidation \
  -resultBundlePath build/macos.xcresult \
  CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= \
  HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements || mac_status=$?
rust_status=0
wait "$rust" || rust_status=$?
echo "macOS tests exited $mac_status, Apple Rust checks exited $rust_status"
(( mac_status == 0 && rust_status == 0 ))
