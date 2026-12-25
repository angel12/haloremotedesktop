#!/usr/bin/env bash
# Only skip Linux on PRs whose entire diff is confined to Apple Swift
# sources and prose. A rename out of a Rust input must show up as a deletion.
set -euo pipefail

required=true
if [[ ${EVENT:-} == pull_request && ${BASE_SHA:-} =~ ^[0-9a-f]{40}$ && ${HEAD_SHA:-} =~ ^[0-9a-f]{40}$ ]]; then
  if git diff --quiet --no-renames "$BASE_SHA...$HEAD_SHA" -- . \
      ':(exclude,glob)app/Halo/**/*.swift' \
      ':(exclude,glob)app/HaloTests/**/*.swift' \
      ':(exclude,glob)app/HaloUITests/**/*.swift' \
      ':(exclude,glob)docs/**/*.md' \
      ':(exclude)README.md' ':(exclude)PRIVACY.md'; then
    required=false
  fi
fi
echo "required=$required"
