#!/bin/zsh
# Regenerates the Annex-B fixtures in crates/h264/tests/fixtures with ffmpeg and libx264.
# Written against: ffmpeg version 9.0.2 (Homebrew), libx264 enabled.
#
# The streams match what the GL.iNet Comet sends: Baseline profile, level 3.1
# (profile_level_id 42E01F), no B-frames, one slice per picture, and SPS/PPS in front of
# every IDR. Every clip is a run of solid frames, so decoded pixels are easy to check.
set -euo pipefail
[[ -d /opt/homebrew/bin ]] && export PATH=/opt/homebrew/bin:$PATH
root=${0:A:h:h}
out=$root/crates/h264/tests/fixtures
tmp=$(mktemp -d)
trap 'rm -rf $tmp' EXIT

# clip <file> <color> <size> <frames>: one closed GOP per clip, so each clip starts with an IDR.
clip() {
  ffmpeg -v error -y -f lavfi -i "color=c=${2}:s=${3}:r=30:d=10" -frames:v $4 \
    -c:v libx264 -profile:v baseline -level 3.1 -pix_fmt yuv420p -bf 0 \
    -x264-params "keyint=6:min-keyint=6:scenecut=0:slices=1:repeat-headers=1:info=0" \
    -f h264 $1
}

# solid-320x240: two IDRs, red then blue.
clip $tmp/red.h264 0xFF0000 320x240 6
clip $tmp/blue.h264 0x0000FF 320x240 6
cat $tmp/red.h264 $tmp/blue.h264 > $out/solid-320x240.h264

# resize: the second clip brings a new SPS. 100 is not a multiple of 16, so it is cropped.
clip $tmp/green.h264 0x00FF00 160x120 4
clip $tmp/white.h264 0xFFFFFF 168x100 4
cat $tmp/green.h264 $tmp/white.h264 > $out/resize-160x120-to-168x100.h264
