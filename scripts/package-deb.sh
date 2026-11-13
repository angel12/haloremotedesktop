#!/bin/sh
# Builds a .deb of the desktop app for Debian, Ubuntu and their derivatives, from a
# release binary: the files scripts/install-linux.sh installs, under /usr.
#
#   scripts/package-deb.sh [--binary PATH] [--version VERSION] [--out DIR]
#
# --binary   the halo binary (default target/release/halo, built if missing)
# --version  the package version (default: the workspace version)
# --out      where the .deb goes (default build/)
#
# Needs dpkg-deb. With dpkg-shlibdeps (dpkg-dev) the libraries the binary links get
# versioned dependencies from the build machine; without it, unversioned ones. Build
# on the oldest release the package should install on, since glibc is versioned.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
binary=$root/target/release/halo
version=""
out=$root/build
while [ $# -gt 0 ]; do
    case "$1" in
        --binary) binary=$2; shift 2 ;;
        --version) version=$2; shift 2 ;;
        --out) out=$2; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[ -x "$binary" ] || cargo build --release --locked -p halo-desktop --manifest-path "$root/Cargo.toml"
if [ -z "$version" ]; then
    version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")
fi
arch=$(dpkg --print-architecture 2>/dev/null || true)
if [ -z "$arch" ]; then
    case $(uname -m) in
        x86_64) arch=amd64 ;;
        aarch64) arch=arm64 ;;
        *) echo "unknown architecture $(uname -m)" >&2; exit 1 ;;
    esac
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stage=$work/halo
"$root/scripts/install-linux.sh" --binary "$binary" --destdir "$stage" --prefix /usr >/dev/null
# The symbols are most of the size (makepkg strips the Arch package the same way).
strip --strip-unneeded "$stage/usr/bin/halo"
# Debian keeps licenses in copyright; the notices stay beside it.
mv "$stage/usr/share/doc/halo" "$stage/usr/share/doc/halo-desktop"
cat > "$stage/usr/share/doc/halo-desktop/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Halo
Source: https://github.com/angel12/haloremotedesktop

Files: *
Copyright: Spencer McGuire
License: proprietary
 All rights reserved. The third-party software Halo includes, and its licenses,
 are listed in /usr/share/doc/halo-desktop/ThirdPartyNotices.txt.
EOF

# Linked libraries, from the binary when dpkg-shlibdeps is there. ALSA is
# libasound2t64 from Debian 13 and Ubuntu 24.04 on, libasound2 before: either will do. Wayland and
# xkbcommon are loaded at run time, so they're named here.
linked="libasound2 | libasound2t64, libc6, libgcc-s1, libstdc++6, zlib1g"
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
    mkdir -p "$work/shlibs/debian"
    # dpkg-shlibdeps reads the binary package's stanza, which needs an Architecture.
    printf 'Source: halo-desktop\n\nPackage: halo-desktop\nArchitecture: any\n' \
        > "$work/shlibs/debian/control"
    # Not in a pipeline, so a failure stops the build instead of leaving Depends empty.
    shlibs=$(cd "$work/shlibs" && dpkg-shlibdeps -O "$stage/usr/bin/halo")
    linked=$(printf '%s\n' "$shlibs" \
        | sed -n 's/^shlibs:Depends=//p' \
        | sed -E 's/libasound2t64( \([^)]*\))?/libasound2t64\1 | libasound2\1/')
    [ -n "$linked" ] || { echo "dpkg-shlibdeps found no libraries" >&2; exit 1; }
fi
size=$(du -sk "$stage/usr" | cut -f1)

mkdir -p "$stage/DEBIAN"
cat > "$stage/DEBIAN/control" <<EOF
Package: halo-desktop
Version: $version
Architecture: $arch
Maintainer: Spencer McGuire <me@ang3l12.com>
Installed-Size: $size
Depends: $linked, libwayland-client0, libxkbcommon0
Recommends: libavcodec62 | libavcodec61 | libavcodec60 | libavcodec59 | libavcodec58 | libavcodec-extra, gnome-keyring | kwalletmanager | keepassxc
Suggests: mesa-vulkan-drivers
Section: net
Priority: optional
Homepage: https://github.com/angel12/haloremotedesktop
Description: Connect to your computers over SSH, RDP, VNC, Proxmox and KVM
 Halo keeps your computers and their sign-ins in an encrypted vault, and opens
 them in tabs: terminals over SSH, and remote screens over RDP, VNC, Proxmox VE
 consoles and GL.iNet or PiKVM devices. Vaults sync between your devices
 through your own Halo server.
 .
 FFmpeg's libavcodec, when installed, decodes KVM video; otherwise Halo's
 built-in decoder does.
EOF

mkdir -p "$out"
deb=$out/halo-desktop_${version}_$arch.deb
dpkg-deb --root-owner-group -Zxz --build "$stage" "$deb" >/dev/null
echo "$deb"
