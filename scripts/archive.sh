#!/bin/zsh
# Archives a signed Halo build with the real entitlements (not -adhoc).
#
#   scripts/archive.sh                 Mac app, Developer ID (default)
#   scripts/archive.sh --development   Mac app, development-signed (runs on this Mac only)
#   scripts/archive.sh --ios           iOS/iPadOS, exported for App Store Connect (TestFlight)
#   scripts/archive.sh --ios --development
#                                      iOS/iPadOS .ipa for the devices registered to the team
#   scripts/archive.sh --app-store     Mac app exported for App Store Connect (Mac TestFlight)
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
method=
notary_profile=
while (( $# )); do
  case $1 in
    --development) method=development ;;
    --app-store) method=app-store-connect ;;
    --ios) platform=ios ;;
    --notarize)
      if [[ -z ${2:-} || $2 == --* ]]; then
        echo "--notarize needs a keychain profile name" >&2
        exit 2
      fi
      notary_profile=$2
      shift ;;
    *) echo "unknown option: $1"; exit 2 ;;
  esac
  shift
done
if [[ -z $method ]]; then
  if [[ $platform == mac ]]; then method=developer-id; else method=app-store-connect; fi
fi
if [[ -n $notary_profile && $method != developer-id ]]; then
  echo "only Developer ID builds can be notarized" >&2
  exit 2
fi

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

export_options=build/export/ExportOptions-$platform.plist
cat > $export_options <<EOF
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
  -exportOptionsPlist $export_options -allowProvisioningUpdates

if [[ $method == app-store-connect ]]; then
  echo "exported to $export_dir; upload it with Xcode's Organizer or Transporter"
elif [[ $platform == mac ]]; then
  app=$export_dir/Halo.app
  codesign --verify --deep --strict $app
  echo "entitlements:"
  codesign -d --entitlements - --xml $app | plutil -p - | grep -E 'keychain|sandbox|network|files|Z4JCFHY88D' || true
  if [[ -n $notary_profile ]]; then
    ditto -c -k --keepParent $app $export_dir/Halo.zip
    xcrun notarytool submit $export_dir/Halo.zip --keychain-profile $notary_profile --wait
    xcrun stapler staple $app
    spctl --assess --type execute --verbose $app
  fi
  echo "built $app (version $(/usr/libexec/PlistBuddy -c "Print :CFBundleShortVersionString" $app/Contents/Info.plist) build $build_number)"
else
  echo "exported to $export_dir; install the .ipa from Xcode's Devices window or Apple Configurator"
fi
