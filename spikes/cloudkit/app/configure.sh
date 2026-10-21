#!/bin/zsh
# Writes Config.xcconfig from ~/.config/halo-spikes/.env and generates the Xcode project.
set -euo pipefail
here=${0:A:h}
source ~/.config/halo-spikes/.env
team=${HALO_TEAM_ID:-}
if [[ -z $team ]]; then
  # Fall back to the team of the Apple Development certificate in the keychain.
  team=$(security find-certificate -c "Apple Development" -p | openssl x509 -noout -subject | sed -nE 's/.*OU *= *([A-Z0-9]+).*/\1/p')
fi
bundle=${HALO_CLOUDKIT_CONTAINER#iCloud.}.syncharness
cat > $here/Config.xcconfig <<X
HALO_TEAM_ID = $team
HALO_CLOUDKIT_CONTAINER = $HALO_CLOUDKIT_CONTAINER
HALO_BUNDLE_ID = $bundle
X
cd $here && xcodegen generate --quiet
echo "configured team=$team bundle=$bundle"
