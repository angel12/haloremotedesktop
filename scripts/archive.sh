#!/bin/zsh
# Archives a signed Halo build with the real entitlements (not -adhoc).
#
#   scripts/archive.sh                 Mac app, Developer ID (default)
#   scripts/archive.sh --development   Mac app, development-signed (runs on this Mac only)
#   scripts/archive.sh --ios           iOS/iPadOS archive and an App Store Connect export (TestFlight)
#   scripts/archive.sh --notarize PROFILE
#                                      Also notarize and staple the Developer ID app, using a
#                                      `xcrun notarytool store-credentials` keychain profile.
#
# The build number defaults to the commit count, so each new commit gives a higher one
# (TestFlight needs that). Override it with BUILD_NUMBER=...
# Output: build/archive/Halo-<platform>.xcarchive and build/export/<platform>/.
set -euo pipefail
root=${0:A:h:h}
cd $root

platform=mac
method=developer-id
notary_profile=
while (( $# )); do
  case $1 in
    --development) method=development ;;
    --ios) platform=ios; method=app-store-connect ;;
    --notarize) notary_profile=${2:?--notarize needs a keychain profile name}; shift ;;
    *) echo "unknown option: $1"; exit 2 ;;
  esac
  shift
done

build_number=${BUILD_NUMBER:-$(git rev-list --count HEAD)}
if [[ -n $(git status --porcelain) ]]; then
  echo "warning: the working tree has uncommitted changes; build $build_number won't match a commit"
fi

scripts/build-xcframework.sh
xcodegen generate --spec app/project.yml

if [[ $platform == mac ]]; then
  destination='generic/platform=macOS'
else
  destination='generic/platform=iOS'
fi
archive=build/archive/Halo-$platform.xcarchive
export_dir=build/export/$platform
rm -rf $archive $export_dir
mkdir -p build/archive $export_dir

# HALO_MAC_ENTITLEMENTS keeps its default (Halo-macOS.entitlements): the real Keychain group.
xcodebuild archive \
  -project app/Halo.xcodeproj -scheme Halo -configuration Release \
  -destination $destination -archivePath $archive \
  -skipPackagePluginValidation -allowProvisioningUpdates \
  CURRENT_PROJECT_VERSION=$build_number

options=build/export/ExportOptions-$platform.plist
cat > $options <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>method</key><string>$method</string>
  <key>teamID</key><string>Z4JCFHY88D</string>
  <key>signingStyle</key><string>automatic</string>
  <key>destination</key><string>export</string>
</dict>
</plist>
EOF
xcodebuild -exportArchive -archivePath $archive -exportPath $export_dir \
  -exportOptionsPlist $options -allowProvisioningUpdates

if [[ $platform == mac ]]; then
  app=$export_dir/Halo.app
  codesign --verify --deep --strict $app
  echo "entitlements:"
  codesign -d --entitlements - --xml $app | plutil -p - | grep -E 'keychain|sandbox|network' || true
  if [[ -n $notary_profile ]]; then
    [[ $method == developer-id ]] || { echo "only Developer ID builds can be notarized"; exit 2; }
    ditto -c -k --keepParent $app $export_dir/Halo.zip
    xcrun notarytool submit $export_dir/Halo.zip --keychain-profile $notary_profile --wait
    xcrun stapler staple $app
    spctl --assess --type execute --verbose $app
  fi
  echo "built $app (version $(defaults read $root/$app/Contents/Info.plist CFBundleShortVersionString) build $build_number)"
else
  echo "exported to $export_dir; upload the .ipa with Xcode's Organizer or Transporter"
fi
