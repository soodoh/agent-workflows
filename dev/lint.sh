#!/usr/bin/env bash
# Run the CI checks locally: shellcheck, a check that the scripts are committed
# executable, a check for leftover merge-conflict markers, actionlint and
# zizmor, at the versions pinned in .github/workflows/ci.yml, then the
# dev/test.sh regression tests (its prompt-path check needs mikefarah's yq, which
# dev/yq-path.sh installs the same way when it isn't on PATH).
# Installs actionlint into a cache directory (checksum verified) when the right
# version isn't on PATH; zizmor runs through pipx or uvx. Pass GH_TOKEN to enable
# zizmor's online audits.
#
# Usage: dev/lint.sh [shellcheck]
# With no argument it runs every check. The "shellcheck" argument runs only that
# check, the file-mode check and the conflict-marker check; CI's step of that
# name calls it, so the file list below is the only one.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

case "${1-}" in
  "") mode=all ;;
  shellcheck) mode=shellcheck ;;
  *) echo "usage: dev/lint.sh [shellcheck]" >&2; exit 2 ;;
esac

echo "shellcheck"
shellcheck scripts/*.sh scripts/lib/*.sh scripts/harnesses/*.sh dev/*.sh dev/stub-gh bin/gh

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
done < <(git ls-files -s -- ':(glob)scripts/*.sh' ':(glob)scripts/harnesses/*.sh' ':(glob)dev/*.sh' dev/stub-gh bin/gh)
# A failed git ls-files in the process substitution above isn't seen by set -e.
((checked > 0)) || { echo "file modes: git ls-files listed no scripts" >&2; exit 1; }
if ((${#not_executable[@]})); then
  echo "not executable in the git index (mode must be 100755):" >&2
  printf '  %s\n' "${not_executable[@]}" >&2
  echo "fix: git update-index --chmod=+x <path>, or chmod +x <path> then git add <path>" >&2
  exit 1
fi

# A leftover merge-conflict marker in any tracked file fails. These are the lines
# git writes: seven "<" or ">" followed by a space or the end of the line, and a
# line of exactly seven "=". Two paths are excluded: dev/lint.sh holds the
# pattern, and .agents/skills/ is vendored, so a legitimate "=======" Markdown
# setext underline in an upstream skill must not fail lint and the file can't be
# edited here; the CI "skills drift" job already fails on any local change to it,
# a leftover marker included. git grep exits 0 when it finds a marker, 1 when it
# finds none, and anything else on an error, so read the status instead of
# letting set -e act.
echo "conflict markers"
status=0
markers="$(git grep -nIE '^(<{7}|>{7})( |$)|^={7}$' -- . ':!dev/lint.sh' ':!.agents/skills')" || status=$?
case "$status" in
  0)
    echo "conflict markers found (path:line:text):" >&2
    printf '  %s\n' "$markers" >&2
    echo "fix: resolve the conflict and remove the marker lines" >&2
    exit 1
    ;;
  1) ;;
  *) echo "conflict markers: git grep failed with status $status" >&2; exit 1 ;;
esac

[[ "$mode" == all ]] || exit 0

ci=.github/workflows/ci.yml
pin() { sed -n "s/.*$1: \([0-9][0-9.]*\).*/\1/p" "$ci" | head -1; }
actionlint_version="$(pin ACTIONLINT_VERSION)"
zizmor_version="$(pin ZIZMOR_VERSION)"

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
