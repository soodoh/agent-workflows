#!/usr/bin/env bash
# Fail when prompt text names a consumer-repo file that some consumer lacks.
#
# Prompt text runs in each consumer's checkout, so a path it names has to exist
# in every consumer. The check reads every `docs/agents/<name>.md` path and every
# mention of CODING_STANDARDS.md or GLOSSARY.md in the prompt text, and reports
# each one that isn't in the allowlist. The bare directory `docs/agents/` is not
# a path to a file and is never flagged. A path is exempt when the sentence that
# names it also names soodoh/agent-workflows (the rule is then stated inline
# with its source). Sentences end at . ! or ? followed by whitespace, and at a
# line break.
#
# Environment:
#   ALLOWLIST  one repo-relative path per line, # starts a comment
#              (default dev/consumer-paths.txt)
#   FILES      space-separated files to read (default prompts/*.md and
#              .github/workflows/*.yml). A .yml or .yaml file contributes the
#              `prompt:` of each step's `with:`; any other file is read whole.
# Needs mikefarah's yq to read workflows. dev/yq-path.sh finds the version pinned
# as YQ_VERSION in .github/workflows/ci.yml, or installs it into a cache
# directory (checksum verified), so no yq needs to be on PATH.
# Prints one `<file>: <path>` line per violation and exits 1 if there are any.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

allowlist="${ALLOWLIST:-dev/consumer-paths.txt}"
if [[ -n "${FILES:-}" ]]; then
  read -r -a files <<<"$FILES"
else
  files=(prompts/*.md prompts/harnesses/*.md .github/workflows/*.yml)
fi

if [[ ! -r "$allowlist" ]]; then
  echo "check-prompt-paths: allowlist $allowlist is missing or unreadable" >&2
  exit 2
fi
allowed="$(sed -e 's/#.*//' -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' "$allowlist" | grep -v '^$' || true)"
path_re='docs/agents/[A-Za-z0-9_.-]+\.md|\b(CODING_STANDARDS|GLOSSARY)\.md'

nl=$'\n'
violations=0
yq=""
for file in "${files[@]}"; do
  case "$file" in
    *.yml | *.yaml)
      # Found on first use, so a run over prompt text alone needs no yq.
      [[ -n "$yq" ]] || yq="$(dev/yq-path.sh)"
      text="$("$yq" '.jobs[].steps[]?.with.prompt // ""' "$file")"
      ;;
    *) text="$(<"$file")" ;;
  esac
  while IFS= read -r sentence; do
    [[ "$sentence" != *soodoh/agent-workflows* ]] || continue
    while IFS= read -r path; do
      [[ -n "$path" ]] || continue
      grep -qxF -- "$path" <<<"$allowed" && continue
      echo "$file: $path"
      violations=$((violations + 1))
    done < <(grep -oE "$path_re" <<<"$sentence" || true)
  done < <(sed -E "s/([.!?])[[:space:]]+/\\1\\${nl}/g" <<<"$text")
done

if ((violations)); then
  echo "Prompt text runs in each consumer's checkout, so it may name a file only if every consumer has it." >&2
  echo "Confirm and add the path to $allowlist, or state the rule inline and name soodoh/agent-workflows as its source." >&2
  exit 1
fi
