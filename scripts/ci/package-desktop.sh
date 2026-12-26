#!/bin/bash
set -euo pipefail

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
name=halo-$version-${GITHUB_SHA::7}-linux-$(uname -m)
mkdir -p dist
scripts/install-linux.sh --binary target/release/halo --destdir "build/$name" --prefix /
strip --strip-unneeded "build/$name/bin/halo"
tar -czf "dist/$name.tar.gz" -C "build/$name" .
deb=$(scripts/package-deb.sh --binary target/release/halo \
  --version "$version+r$RUN.g${GITHUB_SHA::7}" --out dist)
dpkg-deb --info "$deb"
echo "NAME=halo-$version-${GITHUB_SHA::7}-linux" >> "$GITHUB_ENV"
ls -l dist
