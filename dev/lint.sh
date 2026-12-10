#!/usr/bin/env bash
# Run the CI checks locally: shellcheck, a check that the scripts are committed
# executable, actionlint and zizmor, at the versions pinned in
# .github/workflows/ci.yml, then the dev/test.sh regression tests (its
# prompt-path check needs mikefarah's yq).
# Installs actionlint and yq into a cache directory (checksum verified) when the
# right version isn't on PATH; zizmor runs through pipx or uvx. Pass GH_TOKEN to enable
# zizmor's online audits.
#
# Usage: dev/lint.sh [shellcheck]
# With no argument it runs every check. The "shellcheck" argument runs only that
# check and the file-mode check; CI's step of that name calls it, so the file
# list below is the only one.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

case "${1-}" in
  "") mode=all ;;
  shellcheck) mode=shellcheck ;;
  *) echo "usage: dev/lint.sh [shellcheck]" >&2; exit 2 ;;
esac

echo "shellcheck"
shellcheck scripts/*.sh scripts/lib/*.sh dev/*.sh dev/stub-gh

# Scripts that are run directly must be 100755 in the index, which is what gets
# committed and checked out. scripts/lib/*.sh is sourced, so it is exempt: the
# :(glob) pathspecs stop "*" at "/", leaving scripts/lib/ out.
echo "file modes"
not_executable=()
checked=0
# Each line is "<mode> <sha> <stage><TAB><path>".
while IFS=$' \t' read -r file_mode _ _ file; do
  checked=$((checked + 1))
  [[ "$file_mode" == 100755 ]] || not_executable+=("$file")
done < <(git ls-files -s -- ':(glob)scripts/*.sh' ':(glob)dev/*.sh' dev/stub-gh)
# A failed git ls-files in the process substitution above isn't seen by set -e.
((checked > 0)) || { echo "file modes: git ls-files listed no scripts" >&2; exit 1; }
if ((${#not_executable[@]})); then
  echo "not executable in the git index (mode must be 100755):" >&2
  printf '  %s\n' "${not_executable[@]}" >&2
  echo "fix: git update-index --chmod=+x <path>, or chmod +x <path> then git add <path>" >&2
  exit 1
fi

[[ "$mode" == all ]] || exit 0

ci=.github/workflows/ci.yml
pin() { sed -n "s/.*$1: \([0-9][0-9.]*\).*/\1/p" "$ci" | head -1; }
actionlint_version="$(pin ACTIONLINT_VERSION)"
zizmor_version="$(pin ZIZMOR_VERSION)"
yq_version="$(pin YQ_VERSION)"

if ! command -v actionlint >/dev/null || [[ "$(actionlint -version | head -1)" != "$actionlint_version" ]]; then
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) platform=linux_amd64 ;;
    Linux-aarch64) platform=linux_arm64 ;;
    Darwin-arm64) platform=darwin_arm64 ;;
    Darwin-x86_64) platform=darwin_amd64 ;;
    *) echo "no actionlint build for $(uname -s)-$(uname -m)" >&2; exit 1 ;;
  esac
  dir="${XDG_CACHE_HOME:-$HOME/.cache}/agent-workflows/actionlint-$actionlint_version"
  if [[ ! -x "$dir/actionlint" ]]; then
    mkdir -p "$dir"
    base="https://github.com/rhysd/actionlint/releases/download/v${actionlint_version}"
    tarball="actionlint_${actionlint_version}_${platform}.tar.gz"
    (
      cd "$dir"
      curl -fsSLO "$base/$tarball"
      curl -fsSL "$base/actionlint_${actionlint_version}_checksums.txt" | grep " $tarball\$" >checksums.txt
      if command -v sha256sum >/dev/null; then sha256sum -c checksums.txt; else shasum -a 256 -c checksums.txt; fi
      tar xzf "$tarball" actionlint
      rm -f "$tarball" checksums.txt
    )
  fi
  PATH="$dir:$PATH"
fi

if ! command -v yq >/dev/null || [[ "$(yq --version)" != *" v$yq_version" ]]; then
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) platform=linux_amd64 ;;
    Linux-aarch64) platform=linux_arm64 ;;
    Darwin-arm64) platform=darwin_arm64 ;;
    Darwin-x86_64) platform=darwin_amd64 ;;
    *) echo "no yq build for $(uname -s)-$(uname -m)" >&2; exit 1 ;;
  esac
  dir="${XDG_CACHE_HOME:-$HOME/.cache}/agent-workflows/yq-$yq_version"
  if [[ ! -x "$dir/yq" ]]; then
    mkdir -p "$dir"
    base="https://github.com/mikefarah/yq/releases/download/v${yq_version}"
    (
      cd "$dir"
      curl -fsSLo "yq_$platform" "$base/yq_$platform"
      # checksums-bsd has one "<ALGORITHM> (<file>) = <hash>" line per algorithm.
      curl -fsSL "$base/checksums-bsd" | sed -n "s/^SHA256 (yq_$platform) = \\(.*\\)\$/\\1  yq_$platform/p" >checksums.txt
      [[ -s checksums.txt ]] || { echo "no SHA256 line for yq_$platform in checksums-bsd" >&2; exit 1; }
      if command -v sha256sum >/dev/null; then sha256sum -c checksums.txt; else shasum -a 256 -c checksums.txt; fi
      chmod +x "yq_$platform"
      mv "yq_$platform" yq
      rm -f checksums.txt
    )
  fi
  PATH="$dir:$PATH"
fi

echo "actionlint $actionlint_version"
actionlint
actionlint templates/agents.yml

echo "zizmor $zizmor_version"
if command -v pipx >/dev/null; then run=(pipx run "zizmor==$zizmor_version")
elif command -v uvx >/dev/null; then run=(uvx "zizmor==$zizmor_version")
else echo "zizmor needs pipx or uvx" >&2; exit 1; fi
online=(--offline)
[[ -z "${GH_TOKEN:-}" ]] || online=()
"${run[@]}" ${online[@]+"${online[@]}"} .github/workflows .github/actions templates/agents.yml

echo "test"
dev/test.sh
