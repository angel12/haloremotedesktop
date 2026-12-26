#!/bin/bash
set -euo pipefail

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/server/Cargo.toml | head -1)
if [ -z "$version" ]; then
  version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
fi
[ -n "$version" ] || { echo "no version found"; exit 1; }
echo "VERSION=$version" >> "$GITHUB_ENV"
echo "VERSION_SHA=$version-${SHA:0:7}" >> "$GITHUB_ENV"
echo "image tags: latest, $version, $version-${SHA:0:7}"
