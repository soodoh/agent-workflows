#!/usr/bin/env bash
# Print the path of mikefarah's yq at the version pinned as YQ_VERSION in
# .github/workflows/ci.yml, installing it first when it is missing.
#
# Uses the yq on PATH when it is at the pinned version. Otherwise it downloads
# the release build into a cache directory, checks its SHA256 against the
# release's checksums-bsd file, and prints the cached binary. Progress and
# errors go to stderr; stdout is only the path, so callers can write
# yq="$(dev/yq-path.sh)". dev/check-prompt-paths.sh calls it, which makes
# dev/lint.sh and dev/test.sh work without a yq on PATH.
#
# Environment:
#   XDG_CACHE_HOME  cache root (default $HOME/.cache); the binary goes in
#                   agent-workflows/yq-<version> under it
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

version="$(sed -n 's/.*YQ_VERSION: \([0-9][0-9.]*\).*/\1/p' .github/workflows/ci.yml | head -1)"
[[ -n "$version" ]] || { echo "yq-path: no YQ_VERSION in .github/workflows/ci.yml" >&2; exit 1; }

if path="$(command -v yq)" && [[ "$("$path" --version 2>/dev/null)" == *" v$version" ]]; then
  echo "$path"
  exit 0
fi

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) platform=linux_amd64 ;;
  Linux-aarch64) platform=linux_arm64 ;;
  Darwin-arm64) platform=darwin_arm64 ;;
  Darwin-x86_64) platform=darwin_amd64 ;;
  *) echo "yq-path: no yq build for $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

dir="${XDG_CACHE_HOME:-$HOME/.cache}/agent-workflows/yq-$version"
if [[ ! -x "$dir/yq" ]]; then
  echo "yq-path: installing yq $version into $dir" >&2
  mkdir -p "$dir"
  base="https://github.com/mikefarah/yq/releases/download/v${version}"
  # A temp dir inside $dir, so a failed or interrupted install leaves no yq
  # behind and the final mv stays on one filesystem.
  tmp="$(mktemp -d "$dir/install.XXXXXX")"
  trap 'rm -rf "$tmp"' EXIT
  (
    cd "$tmp"
    curl -fsSLo "yq_$platform" "$base/yq_$platform"
    # checksums-bsd has one "<ALGORITHM> (<file>) = <hash>" line per algorithm.
    curl -fsSL "$base/checksums-bsd" | sed -n "s/^SHA256 (yq_$platform) = \\(.*\\)\$/\\1  yq_$platform/p" >checksums.txt
    [[ -s checksums.txt ]] || { echo "yq-path: no SHA256 line for yq_$platform in checksums-bsd" >&2; exit 1; }
    if command -v sha256sum >/dev/null; then sha256sum -c checksums.txt >&2; else shasum -a 256 -c checksums.txt >&2; fi
    chmod +x "yq_$platform"
  )
  mv "$tmp/yq_$platform" "$dir/yq"
fi
echo "$dir/yq"
