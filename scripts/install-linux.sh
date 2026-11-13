#!/bin/sh
# Installs the desktop app's files into a prefix: the binary, the .desktop entry, the
# icons, the AppStream metadata and the third-party notices. The Arch package and the
# release tarball both use it.
#
#   scripts/install-linux.sh [--binary PATH] [--destdir DIR] [--prefix PREFIX]
#
# --binary   the halo binary (default target/release/halo, built if missing)
# --destdir  a staging root, as packagers use (default: none)
# --prefix   where the files go under it (default /usr/local)
#
# For the tarball, `--destdir DIR --prefix /` gives bin/ and share/ at the top, so
# `tar -xf … -C ~/.local` installs it for one user.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
binary=""
destdir=""
prefix=/usr/local
while [ $# -gt 0 ]; do
    case "$1" in
        --binary) binary=$2; shift 2 ;;
        --destdir) destdir=$2; shift 2 ;;
        --prefix) prefix=$2; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

if [ -z "$binary" ]; then
    binary=$root/target/release/halo
    [ -x "$binary" ] || cargo build --release --locked -p halo-desktop --manifest-path "$root/Cargo.toml"
fi

app=com.spencermcguire.halord
linux=$root/packaging/linux
base=$destdir/${prefix#/}
base=${base%/}

install -Dm755 "$binary" "$base/bin/halo"
install -Dm644 "$linux/$app.desktop" "$base/share/applications/$app.desktop"
install -Dm644 "$linux/$app.metainfo.xml" "$base/share/metainfo/$app.metainfo.xml"
for size in 16 24 32 48 64 128 256 512; do
    install -Dm644 "$linux/icons/halo-$size.png" \
        "$base/share/icons/hicolor/${size}x$size/apps/$app.png"
done
install -Dm644 "$root/crates/desktop/ThirdPartyNotices.txt" \
    "$base/share/doc/halo/ThirdPartyNotices.txt"
echo "installed into ${base:-/}"
