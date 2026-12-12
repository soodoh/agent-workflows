#!/usr/bin/env bash
# Regression tests for the guard scripts, run offline against dev/stub-gh, for
# the bin/gh wrapper, run against stub gh binaries on a PATH each case builds,
# and the check of the repo's own prompt text (dev/check-prompt-paths.sh, which
# installs a pinned yq into the cache on first use, via dev/yq-path.sh).
#
# Each case is a function named t_<name>. It runs in a subshell with a fresh
# temp dir ($CASE_DIR) and gh log. A passing case prints `ok` and its name; a
# failing one prints `FAIL` and its name, then its failures and the script's
# stderr. The suite exits non-zero if any case fails. Pass case names to run
# only those, with or without the t_ prefix (`dev/test.sh foo` and
# `dev/test.sh t_foo` both run t_foo); an unknown name runs no case and exits 1.
#
# To add a case: put the fixtures for the gh calls it makes in a directory per
# scenario under dev/fixtures/ (see dev/stub-gh for the format; cases share
# directories, so the names describe the scenario, not the case), then write
#
#   t_my_case() {
#     fixtures my-case review-result      # searched in this order
#     run scripts/review-result.sh REPO=soodoh/example VERDICT=pass ...
#     expect_status 0
#     expect_call 'pr comment 7 -R soodoh/example --body *'
#   }
#
# Patterns match a whole gh log line, and only `*` is a wildcard (see
# dev/stub-gh). A case also fails if the script made a gh call with no fixture,
# or if the stub hit a broken fixture setup.
#
# No `set -e`: a failed check records a failure and the case goes on, so one
# run reports every failure in a case.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit
ROOT="$PWD"

# timeout: the command prefix for a 60s limit. Stock macOS has no `timeout`;
# use coreutils' `gtimeout` there. Without either, refuse to run: a case with
# no limit can hang the suite.
if command -v timeout >/dev/null; then timeout=(timeout 60)
elif command -v gtimeout >/dev/null; then timeout=(gtimeout 60)
else
  echo "dev/test.sh needs timeout or gtimeout (on macOS: brew install coreutils)" >&2
  exit 1
fi
# run sets HOME to the case's temp dir, so pass the real cache root through or
# dev/yq-path.sh would download yq again in every case.
CACHE_HOME="${XDG_CACHE_HOME:-$HOME/.cache}"
# Remove the current case's temp dir if the run is interrupted.
trap '[[ -z "${CASE_DIR:-}" ]] || rm -rf "$CASE_DIR"' EXIT

# fixtures DIR...: the fixture directories under dev/fixtures, searched in order.
fixtures() {
  local dir list=""
  for dir in "$@"; do list+="${list:+:}$ROOT/dev/fixtures/$dir"; done
  STUB_GH_FIXTURES="$list"
}

# run SCRIPT [NAME=VALUE...]: run SCRIPT with only these variables (plus PATH,
# HOME, XDG_CACHE_HOME, RUNNER_TEMP, GITHUB_STEP_SUMMARY and the stub's), with stdin from
# /dev/null and a 60s timeout on the script run. Sets $status, and writes
# $CASE_DIR/stdout and $CASE_DIR/stderr. A case sets script_args=(ARG...) first
# for a script that takes positional arguments, such as gate.sh.
script_args=()
run() {
  local script="$1"
  shift
  env -i PATH="$CASE_DIR/bin:$PATH" HOME="$CASE_DIR" XDG_CACHE_HOME="$CACHE_HOME" RUNNER_TEMP="$CASE_DIR/runner" \
    GITHUB_STEP_SUMMARY="$CASE_DIR/summary" \
    STUB_GH_FIXTURES="${STUB_GH_FIXTURES:-}" STUB_GH_LOG="$CASE_DIR/gh.log" "$@" \
    "${timeout[@]}" "$ROOT/$script" ${script_args[@]+"${script_args[@]}"} </dev/null >"$CASE_DIR/stdout" 2>"$CASE_DIR/stderr"
  status=$?
}

# stub_call FIXTURE_DIR LOG ARGS...: call dev/stub-gh directly (for the stub's
# own cases), with a 60s timeout. Stdin and stderr are the caller's.
stub_call() {
  local dir="$1" log="$2"
  shift 2
  STUB_GH_FIXTURES="$dir" STUB_GH_LOG="$log" "${timeout[@]}" "$CASE_DIR/bin/gh" "$@"
}

fail() { printf '  %s\n' "$*" >>"$CASE_DIR/failures"; }

# glob PATTERN: PATTERN as a bash glob in which only `*` is special.
# A copy of the one in dev/stub-gh (which runs on its own as `gh`); keep both
# equal so assertions match the way fixtures do.
# shellcheck disable=SC2001 # a ${var//} replacement can't use \& before bash 5.2
glob() { sed 's/[^*]/\\&/g' <<<"$1"; }

# has_line FILE PATTERN: some line of FILE matches PATTERN.
has_line() {
  local line pattern
  pattern="$(glob "$2")"
  while IFS= read -r line || [[ -n "$line" ]]; do
    # shellcheck disable=SC2053 # the right side is a glob on purpose
    [[ "$line" == $pattern ]] && return 0
  done <"$1"
  return 1
}

expect_status() {
  [[ "$status" == "$1" ]] || fail "exit status $status, expected $1"
}

# expect_output PATTERN: a line of stdout (e.g. key=value) matches.
expect_output() {
  has_line "$CASE_DIR/stdout" "$1" || fail "no stdout line matches: $1"
}

expect_no_output() {
  if has_line "$CASE_DIR/stdout" "$1"; then fail "unexpected stdout line: $1"; fi
}

# expect_stderr PATTERN / expect_no_stderr PATTERN: a line of the script's
# stderr does or doesn't match.
expect_stderr() {
  has_line "$CASE_DIR/stderr" "$1" || fail "no stderr line matches: $1"
}
expect_no_stderr() {
  if has_line "$CASE_DIR/stderr" "$1"; then fail "unexpected stderr line: $1"; fi
}

# expect_call PATTERN / expect_no_call PATTERN: a gh call (with its
# `<<< payload`, if any) does or doesn't match.
expect_call() {
  has_line "$CASE_DIR/gh.log" "$1" || fail "no gh call matches: $1"
}
expect_no_call() {
  if has_line "$CASE_DIR/gh.log" "$1"; then fail "unexpected gh call: $1"; fi
}

# expect_call_before FIRST SECOND: the first gh call matching FIRST is logged
# before the first one matching SECOND (both must exist).
expect_call_before() {
  local line n=0 first=0 second=0 p1 p2
  p1="$(glob "$1")"
  p2="$(glob "$2")"
  while IFS= read -r line || [[ -n "$line" ]]; do
    n=$((n + 1))
    # shellcheck disable=SC2053 # the right side is a glob on purpose
    [[ "$first" == 0 && "$line" == $p1 ]] && first=$n
    # shellcheck disable=SC2053
    [[ "$second" == 0 && "$line" == $p2 ]] && second=$n
  done <"$CASE_DIR/gh.log"
  if [[ "$first" == 0 || "$second" == 0 ]]; then
    fail "expect_call_before: both '$1' and '$2' must match a gh call"
  elif ((first > second)); then
    fail "gh call matching '$1' came after the one matching '$2'"
  fi
}

# expect_call_count N PATTERN: exactly N gh calls match PATTERN.
expect_call_count() {
  local want="$1" line pattern n=0
  pattern="$(glob "$2")"
  while IFS= read -r line || [[ -n "$line" ]]; do
    # shellcheck disable=SC2053 # the right side is a glob on purpose
    [[ "$line" == $pattern ]] && n=$((n + 1))
  done <"$CASE_DIR/gh.log"
  [[ "$n" == "$want" ]] || fail "$n gh calls match, expected $want: $2"
}

# expect_call_order FIRST THEN: some gh call matches each pattern, and the
# first call that matches FIRST comes before the first that matches THEN.
expect_call_order() {
  local line first="" then="" n=0 p1 p2
  p1="$(glob "$1")" p2="$(glob "$2")"
  while IFS= read -r line || [[ -n "$line" ]]; do
    n=$((n + 1))
    # shellcheck disable=SC2053 # the right side is a glob on purpose
    [[ -z "$first" && "$line" == $p1 ]] && first="$n"
    # shellcheck disable=SC2053
    [[ -z "$then" && "$line" == $p2 ]] && then="$n"
  done <"$CASE_DIR/gh.log"
  if [[ -z "$first" || -z "$then" ]]; then
    fail "no gh call matches $([[ -z "$first" ]] && printf '%s' "$1" || printf '%s' "$2")"
  elif ((first >= then)); then
    fail "gh call order: expected '$1' before '$2'"
  fi
}

run_case() {
  local name="$1"
  CASE_DIR="$(mktemp -d)"
  mkdir -p "$CASE_DIR/bin" "$CASE_DIR/runner"
  ln -s "$ROOT/dev/stub-gh" "$CASE_DIR/bin/gh"
  touch "$CASE_DIR/gh.log" "$CASE_DIR/summary" "$CASE_DIR/stdout" "$CASE_DIR/stderr" "$CASE_DIR/failures"
  ("t_$name") || fail "case function returned non-zero"
  if grep -q '^UNMATCHED ' "$CASE_DIR/gh.log"; then
    fail "gh calls without a fixture:"
    sed -n 's/^UNMATCHED /    gh /p' "$CASE_DIR/gh.log" >>"$CASE_DIR/failures"
  fi
  if grep -q '^STUB-ERROR ' "$CASE_DIR/gh.log"; then
    fail "stub-gh errors:"
    sed -n 's/^STUB-ERROR /    /p' "$CASE_DIR/gh.log" >>"$CASE_DIR/failures"
  fi
  if [[ -s "$CASE_DIR/failures" ]]; then
    printf 'FAIL %s\n' "$name"
    cat "$CASE_DIR/failures"
    printf '  stderr:\n'
    sed 's/^/    /' "$CASE_DIR/stderr"
    rm -rf "$CASE_DIR"
    return 1
  fi
  printf 'ok   %s\n' "$name"
  rm -rf "$CASE_DIR"
}

## dev/stub-gh

t_stub_applies_jq_and_logs_payloads() {
  mkdir -p "$CASE_DIR/fx"
  printf 'match: api x --jq *\n---\n{"a": [1, 2]}\n' >"$CASE_DIR/fx/a.fixture"
  printf 'match: api y --input -\n' >"$CASE_DIR/fx/b.fixture"
  printf 'hello\nworld\n' >"$CASE_DIR/body.md"
  printf 'match: pr comment 1 --body-file *\n' >"$CASE_DIR/fx/c.fixture"
  local out
  out="$(stub_call "$CASE_DIR/fx" "$CASE_DIR/gh.log" api x --jq '.a[]' </dev/null)"
  [[ "$out" == $'1\n2' ]] || fail "--jq output was: $out"
  stub_call "$CASE_DIR/fx" "$CASE_DIR/gh.log" api y --input - <<<'{"k": 1}'
  stub_call "$CASE_DIR/fx" "$CASE_DIR/gh.log" pr comment 1 --body-file "$CASE_DIR/body.md" </dev/null
  expect_call 'api x --jq .a[]'
  expect_call 'api y --input - <<< {"k": 1}'
  expect_call 'pr comment 1 --body-file * <<< hello\nworld'
}

t_stub_fails_on_unmatched_call() {
  mkdir -p "$CASE_DIR/fx"
  status=0
  stub_call "$CASE_DIR/fx" "$CASE_DIR/stub.log" pr view 1 </dev/null 2>"$CASE_DIR/stderr" || status=$?
  expect_status 127
  has_line "$CASE_DIR/stub.log" 'UNMATCHED pr view 1' || fail "unmatched call not logged"
  grep -q 'no fixture for: gh pr view 1' "$CASE_DIR/stderr" || fail "unmatched call not reported on stderr"
}

t_stub_fixture_sets_exit_and_stderr() {
  mkdir -p "$CASE_DIR/fx"
  printf 'match: pr merge 1 --disable-auto\nexit: 1\nstderr: GraphQL: denied\n---\n' >"$CASE_DIR/fx/a.fixture"
  status=0
  stub_call "$CASE_DIR/fx" "$CASE_DIR/gh.log" pr merge 1 --disable-auto </dev/null 2>"$CASE_DIR/stderr" || status=$?
  expect_status 1
  expect_stderr 'GraphQL: denied'
  expect_call 'pr merge 1 --disable-auto'
}

t_stub_reports_setup_errors() {
  mkdir -p "$CASE_DIR/fx"
  printf 'exit: 0\n---\n' >"$CASE_DIR/fx/a.fixture"
  local log="$CASE_DIR/stub.log" s1=0 s2=0 s3=0
  stub_call "" "$log" pr view 1 </dev/null 2>/dev/null || s1=$?
  stub_call "$CASE_DIR/fx" "$log" pr view 1 </dev/null 2>/dev/null || s2=$?
  stub_call "$CASE_DIR/fx" "$log" pr comment 1 --body-file - <<<'x' 2>/dev/null || s3=$?
  [[ "$s1 $s2 $s3" == "2 2 2" ]] || fail "exit statuses were $s1 $s2 $s3, expected 2 2 2"
  has_line "$log" 'STUB-ERROR STUB_GH_FIXTURES is not set: gh pr view 1' || fail "unset fixtures not logged"
  has_line "$log" 'STUB-ERROR */a.fixture has no match: line' || fail "fixture without match: not logged"
  has_line "$log" 'STUB-ERROR --body-file - is not supported*' || fail "--body-file - not logged"
}

t_stub_reports_broken_fixtures() {
  mkdir -p "$CASE_DIR/fx" "$CASE_DIR/typo" "$CASE_DIR/exit" "$CASE_DIR/json"
  printf 'match: pr view 1\n---\n{}\n' >"$CASE_DIR/fx/a.fixture"
  printf 'match: pr view 1\nexti: 1\n---\n' >"$CASE_DIR/typo/a.fixture"
  printf 'match: pr view 1\nexit: one\n---\n' >"$CASE_DIR/exit/a.fixture"
  printf 'match: pr view 1 --jq *\n---\n{"a": \n' >"$CASE_DIR/json/a.fixture"
  local log="$CASE_DIR/stub.log" s1=0 s2=0 s3=0 s4=0
  stub_call "$CASE_DIR/missing:$CASE_DIR/fx" "$log" pr view 1 </dev/null >/dev/null 2>&1 || s1=$?
  stub_call "$CASE_DIR/typo" "$log" pr view 1 </dev/null 2>/dev/null || s2=$?
  stub_call "$CASE_DIR/exit" "$log" pr view 1 </dev/null 2>/dev/null || s3=$?
  stub_call "$CASE_DIR/json" "$log" pr view 1 --jq .a </dev/null 2>/dev/null || s4=$?
  [[ "$s1 $s2 $s3 $s4" == "2 2 2 2" ]] || fail "exit statuses were $s1 $s2 $s3 $s4, expected 2 2 2 2"
  has_line "$log" 'STUB-ERROR fixture directory */missing does not exist: gh pr view 1' ||
    fail "missing fixture directory not logged"
  has_line "$log" 'STUB-ERROR */a.fixture has an unknown header line: exti: 1' || fail "unknown header not logged"
  has_line "$log" 'STUB-ERROR */a.fixture has a non-numeric exit: one' || fail "non-numeric exit: not logged"
  has_line "$log" "STUB-ERROR */a.fixture has a body that isn't valid JSON: gh pr view 1 --jq .a" ||
    fail "invalid JSON body not logged"
}

t_stub_reports_jq_and_body_file_errors() {
  mkdir -p "$CASE_DIR/empty" "$CASE_DIR/arr"
  printf 'match: pr view 1 --jq *\n' >"$CASE_DIR/empty/a.fixture"
  printf 'match: pr view 1 --jq *\n---\n[1]\n' >"$CASE_DIR/arr/a.fixture"
  printf 'match: pr comment 1 --body-file *\n' >"$CASE_DIR/arr/b.fixture"
  local log="$CASE_DIR/stub.log" s1=0 s2=0 s3=0
  stub_call "$CASE_DIR/empty" "$log" pr view 1 --jq .a </dev/null 2>/dev/null || s1=$?
  stub_call "$CASE_DIR/arr" "$log" pr view 1 --jq .a </dev/null 2>/dev/null || s2=$?
  stub_call "$CASE_DIR/arr" "$log" pr comment 1 --body-file "$CASE_DIR/nope.md" </dev/null 2>/dev/null || s3=$?
  [[ "$s1 $s2 $s3" == "2 2 2" ]] || fail "exit statuses were $s1 $s2 $s3, expected 2 2 2"
  has_line "$log" 'STUB-ERROR */a.fixture has an empty body: gh pr view 1 --jq .a' || fail "empty body not logged"
  has_line "$log" 'STUB-ERROR jq failed on */a.fixture: gh pr view 1 --jq .a' || fail "jq error not logged"
  has_line "$log" 'STUB-ERROR --body-file */nope.md is not readable: *' || fail "unreadable --body-file not logged"
}

# A broken fixture after the match, in the same or a later directory, still
# fails the call.
t_stub_checks_fixtures_after_the_match() {
  mkdir -p "$CASE_DIR/fx" "$CASE_DIR/later"
  printf 'match: pr view 1\n---\n{}\n' >"$CASE_DIR/fx/a.fixture"
  printf 'match: pr view 2\nexti: 1\n---\n' >"$CASE_DIR/fx/b.fixture"
  printf 'match: pr view 1\n---\n{}\n' >"$CASE_DIR/later/a.fixture"
  local log="$CASE_DIR/stub.log" s1=0 s2=0
  stub_call "$CASE_DIR/fx" "$log" pr view 1 </dev/null >/dev/null 2>&1 || s1=$?
  stub_call "$CASE_DIR/later:$CASE_DIR/missing" "$log" pr view 1 </dev/null >/dev/null 2>&1 || s2=$?
  [[ "$s1 $s2" == "2 2" ]] || fail "exit statuses were $s1 $s2, expected 2 2"
  has_line "$log" 'STUB-ERROR */b.fixture has an unknown header line: exti: 1' ||
    fail "broken fixture after the match not logged"
  has_line "$log" 'STUB-ERROR fixture directory */missing does not exist: gh pr view 1' ||
    fail "missing directory after the match not logged"
}

# `exit:` must be 0-255 (so `exit 256` can't turn into a silent 0), and
# leading zeros are stripped (so `exit: 00` returns the body like `exit: 0`).
t_stub_checks_exit_values() {
  mkdir -p "$CASE_DIR/zero" "$CASE_DIR/one" "$CASE_DIR/big"
  printf 'match: pr view 1\nexit: 00\n---\nbody\n' >"$CASE_DIR/zero/a.fixture"
  printf 'match: pr view 1\nexit: 01\n---\n' >"$CASE_DIR/one/a.fixture"
  printf 'match: pr view 1\nexit: 256\n---\n' >"$CASE_DIR/big/a.fixture"
  local log="$CASE_DIR/stub.log" out s1=0 s2=0 s3=0
  out="$(stub_call "$CASE_DIR/zero" "$log" pr view 1 </dev/null)" || s1=$?
  stub_call "$CASE_DIR/one" "$log" pr view 1 </dev/null 2>/dev/null || s2=$?
  stub_call "$CASE_DIR/big" "$log" pr view 1 </dev/null 2>/dev/null || s3=$?
  [[ "$s1 $s2 $s3" == "0 1 2" ]] || fail "exit statuses were $s1 $s2 $s3, expected 0 1 2"
  [[ "$out" == body ]] || fail "exit: 00 printed: $out"
  has_line "$log" 'STUB-ERROR */a.fixture has an exit: outside 0-255: 256' || fail "exit: 256 not logged"
}

# A repeated header line is an error, not a silent override.
t_stub_reports_repeated_header_lines() {
  mkdir -p "$CASE_DIR/match" "$CASE_DIR/exit" "$CASE_DIR/err"
  printf 'match: pr view 1\nmatch: pr view 2\n---\n' >"$CASE_DIR/match/a.fixture"
  printf 'match: pr view 1\nexit: 0\nexit: 1\n---\n' >"$CASE_DIR/exit/a.fixture"
  printf 'match: pr view 1\nstderr: a\nstderr: b\n---\n' >"$CASE_DIR/err/a.fixture"
  local log="$CASE_DIR/stub.log" s1=0 s2=0 s3=0
  stub_call "$CASE_DIR/match" "$log" pr view 1 </dev/null 2>/dev/null || s1=$?
  stub_call "$CASE_DIR/exit" "$log" pr view 1 </dev/null 2>/dev/null || s2=$?
  stub_call "$CASE_DIR/err" "$log" pr view 1 </dev/null 2>/dev/null || s3=$?
  [[ "$s1 $s2 $s3" == "2 2 2" ]] || fail "exit statuses were $s1 $s2 $s3, expected 2 2 2"
  has_line "$log" 'STUB-ERROR */a.fixture has more than one match: line' || fail "repeated match: not logged"
  has_line "$log" 'STUB-ERROR */a.fixture has more than one exit: line' || fail "repeated exit: not logged"
  has_line "$log" 'STUB-ERROR */a.fixture has more than one stderr: line' || fail "repeated stderr: not logged"
}

t_has_line_checks_a_last_line_without_newline() {
  printf 'first\nlast' >"$CASE_DIR/file"
  has_line "$CASE_DIR/file" 'last' || fail "last line without a newline was skipped"
}

## bin/gh, against stub gh binaries (#180)

# These cases can't use `run`: its PATH holds the runner's own gh. Each builds
# a PATH from case dirs only: wrapper copies (cp, so readlink -f tells them
# apart), $CASE_DIR/real with the stub gh, and $CASE_DIR/tools with only the
# tools the wrapper and the stub need.

# wrapper_setup: make $CASE_DIR/tools and a stub gh in $CASE_DIR/real. The stub
# writes its arguments (one `[arg]` per line), stdin and `env` output to
# args.D, stdin.D and env.D in $CASE_DIR/out, where D is GH_STUB_DEPTH
# (default 0), and exits with GH_STUB_EXIT (default 0). With GH_STUB_NEST set,
# at depth 0 it runs `gh inner` as a child process at depth 1 and writes that
# call's status to $CASE_DIR/out/inner-status.
wrapper_setup() {
  local tool
  mkdir -p "$CASE_DIR/tools" "$CASE_DIR/real" "$CASE_DIR/out"
  for tool in bash cat env readlink; do
    ln -s "$(command -v "$tool")" "$CASE_DIR/tools/$tool"
  done
  cat >"$CASE_DIR/real/gh" <<'STUB'
#!/usr/bin/env bash
out="${GH_STUB_OUT:?}" depth="${GH_STUB_DEPTH:-0}"
printf '[%s]\n' "$@" >"$out/args.$depth"
cat >"$out/stdin.$depth"
env >"$out/env.$depth"
if [[ -n "${GH_STUB_NEST-}" && "$depth" == 0 ]]; then
  GH_STUB_DEPTH=1 gh inner </dev/null
  echo "$?" >"$out/inner-status"
fi
exit "${GH_STUB_EXIT:-0}"
STUB
  chmod +x "$CASE_DIR/real/gh"
}

# wrapper_copy DIR: a copy of bin/gh in $CASE_DIR/DIR.
wrapper_copy() {
  mkdir -p "$CASE_DIR/$1"
  cp "$ROOT/bin/gh" "$CASE_DIR/$1/gh"
}

# run_wrapper DIRS WRAPPER [NAME=VALUE...] -- [ARG...]: run WRAPPER (a path
# under $CASE_DIR) with PATH set to DIRS (colon-separated dirs under $CASE_DIR)
# then tools, with only these variables plus HOME and GH_STUB_OUT, and a 10s
# timeout. Stdin is the caller's. Sets $status, and writes $CASE_DIR/stdout and
# $CASE_DIR/stderr.
run_wrapper() {
  local dirs="$1" wrapper="$2" path="" dir vars=()
  shift 2
  while (($#)) && [[ "$1" != -- ]]; do
    vars+=("$1")
    shift
  done
  shift
  while IFS= read -r -d : dir; do path+="$CASE_DIR/$dir:"; done <<<"$dirs:"
  "${timeout[0]}" 10 env -i PATH="${path}$CASE_DIR/tools" HOME="$CASE_DIR" GH_STUB_OUT="$CASE_DIR/out" \
    ${vars[@]+"${vars[@]}"} "$CASE_DIR/$wrapper" "$@" >"$CASE_DIR/stdout" 2>"$CASE_DIR/stderr"
  status=$?
}

# The variables bin/gh always unsets. Keep this list equal to its unset_args:
# t_gh_wrapper_unsets_agent_variables fails when they differ.
gh_wrapper_vars=(
  ANTIGRAVITY_AGENT AI_AGENT AUGMENT_AGENT CLAUDECODE CLAUDE_CODE CLAUDE_CODE_IS_COWORK
  CODEX_CI CODEX_SANDBOX CODEX_THREAD_ID COPILOT_CLI CURSOR_AGENT CURSOR_EXTENSION_HOST_ROLE
  CURSOR_TRACE_ID GEMINI_CLI GOOSE_PROVIDER OPENCODE REPL_ID
)

# Two copies on PATH would exec each other forever without the PID guard. The
# 10s timeout would end such a loop with 124, not 126.
t_gh_wrapper_refuses_two_copies_on_path() {
  wrapper_setup
  wrapper_copy w1
  wrapper_copy w2
  run_wrapper w1:w2:real w1/gh -- pr list </dev/null
  expect_status 126
  expect_stderr 'gh wrapper: recursion (another gh wrapper on PATH)'
  [[ ! -e "$CASE_DIR/out/args.0" ]] || fail "the stub gh was reached"
}

# A copy run by path that reaches another copy on PATH is refused too, though
# that chain would end at the real gh (noted in the #179 review). This pins
# today's behaviour: change it here if bin/gh starts allowing the hop.
t_gh_wrapper_refuses_a_copy_reached_through_another_copy() {
  wrapper_setup
  wrapper_copy w1
  wrapper_copy checkout
  run_wrapper w1:real checkout/gh -- pr list </dev/null
  expect_status 126
  expect_stderr 'gh wrapper: recursion (another gh wrapper on PATH)'
  [[ ! -e "$CASE_DIR/out/args.0" ]] || fail "the stub gh was reached"
}

t_gh_wrapper_passes_args_stdin_and_status_through() {
  wrapper_setup
  wrapper_copy w1
  run_wrapper w1:real w1/gh GH_STUB_EXIT=3 -- pr create --title "two  words" "" <<<'some input'
  expect_status 3
  [[ "$(cat "$CASE_DIR/out/args.0")" == $'[pr]\n[create]\n[--title]\n[two  words]\n[]' ]] ||
    fail "the stub gh got arguments: $(cat "$CASE_DIR/out/args.0")"
  [[ "$(cat "$CASE_DIR/out/stdin.0")" == 'some input' ]] ||
    fail "the stub gh got stdin: $(cat "$CASE_DIR/out/stdin.0")"
}

t_gh_wrapper_unsets_agent_variables() {
  local listed name vars=()
  listed="$(sed -n 's/^  -u \([A-Z_]*\)$/\1/p' "$ROOT/bin/gh" | tr '\n' ' ')"
  [[ "$listed" == "${gh_wrapper_vars[*]} " ]] ||
    fail "bin/gh unsets $listed; the test expects ${gh_wrapper_vars[*]}"
  for name in "${gh_wrapper_vars[@]}"; do vars+=("$name=1"); done
  wrapper_setup
  wrapper_copy w1
  run_wrapper w1:real w1/gh "${vars[@]}" AGENT=amp TERM_PROGRAM=kiro KEEP_ME=1 -- pr view 1 </dev/null
  expect_status 0
  for name in "${gh_wrapper_vars[@]}" AGENT TERM_PROGRAM; do
    if has_line "$CASE_DIR/out/env.0" "$name=*"; then fail "$name reached the stub gh"; fi
  done
  has_line "$CASE_DIR/out/env.0" 'KEEP_ME=1' || fail "KEEP_ME didn't reach the stub gh"
}

# gh matches AGENT and TERM_PROGRAM by value, so other values pass through.
t_gh_wrapper_keeps_other_agent_and_term_program_values() {
  wrapper_setup
  wrapper_copy w1
  run_wrapper w1:real w1/gh AGENT=other TERM_PROGRAM=vscode -- pr view 1 </dev/null
  expect_status 0
  has_line "$CASE_DIR/out/env.0" 'AGENT=other' || fail "AGENT=other didn't reach the stub gh"
  has_line "$CASE_DIR/out/env.0" 'TERM_PROGRAM=vscode' || fail "TERM_PROGRAM=vscode didn't reach the stub gh"
}

# A gh that the real gh starts as a child process has a new PID, so the guard
# lets it through.
t_gh_wrapper_allows_a_nested_child_call() {
  wrapper_setup
  wrapper_copy w1
  run_wrapper w1:real w1/gh GH_STUB_NEST=1 -- pr list </dev/null
  expect_status 0
  [[ "$(cat "$CASE_DIR/out/args.1" 2>/dev/null)" == '[inner]' ]] ||
    fail "the nested gh call didn't reach the stub gh"
  [[ "$(cat "$CASE_DIR/out/inner-status" 2>/dev/null)" == 0 ]] ||
    fail "the nested gh call exited $(cat "$CASE_DIR/out/inner-status" 2>/dev/null)"
}

# A symlink to the wrapper in another PATH dir resolves to the wrapper's own
# file, so it is skipped, whichever of the two entries runs.
t_gh_wrapper_skips_a_symlink_to_itself() {
  local entry
  wrapper_setup
  wrapper_copy w1
  mkdir -p "$CASE_DIR/link"
  ln -s "$CASE_DIR/w1/gh" "$CASE_DIR/link/gh"
  for entry in w1/gh link/gh; do
    rm -f "$CASE_DIR/out/args.0"
    run_wrapper link:w1:real "$entry" -- pr list </dev/null
    [[ "$status" == 0 ]] || fail "run as $entry: exit status $status, expected 0"
    [[ -e "$CASE_DIR/out/args.0" ]] || fail "run as $entry: the stub gh wasn't reached"
  done
}

# The message names the directory of the resolved wrapper file.
t_gh_wrapper_fails_when_no_other_gh_is_on_path() {
  local dir
  wrapper_setup
  wrapper_copy w1
  mkdir -p "$CASE_DIR/link"
  ln -s "$CASE_DIR/w1/gh" "$CASE_DIR/link/gh"
  dir="$(cd -P "$CASE_DIR/w1" && pwd)"
  run_wrapper link:w1 link/gh -- pr list </dev/null
  expect_status 127
  expect_stderr "gh wrapper: no gh found on PATH outside $dir"
}

## scripts/review-result.sh

review_env=(REPO=soodoh/example PR=7 HEAD_SHA=abc123 KIND=agent "SUMMARY=Looks good")

t_review_protected_path_needs_human() {
  fixtures review-protected-path review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass
  expect_status 0
  expect_output 'https://github.com/soodoh/example/runs/1'
  expect_call 'api -X POST repos/soodoh/example/check-runs --input - --jq .html_url <<< *"conclusion": "failure"*"title": "Needs a human decision"*.github/workflows/ci.yml*'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh agent review needs a human decision*'
}

t_review_no_protected_path_passes() {
  fixtures review-no-protected-path review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass
  expect_status 0
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*"title": "Approved by agent review"*'
  expect_no_call 'pr edit *'
  expect_no_call 'pr merge *'
  expect_no_call 'pr comment *'
}

t_review_protected_paths_off_skips_check() {
  fixtures review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass PROTECTED_PATHS=
  expect_status 0
  expect_no_call '*/pulls/7/files*'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
  expect_no_call 'pr comment *'
}

## escalate (scripts/lib/common.sh), through review-result.sh VERDICT=human

t_escalate_disables_auto_merge() {
  fixtures review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call 'pr view 7 -R soodoh/example --json autoMergeRequest --jq *'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  expect_call 'issue edit 12 -R soodoh/example --add-label ready-for-human --remove-label ready-for-agent'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh agent review needs a human decision on this PR: Looks good'
  expect_no_stderr '*auto-merge*'
}

t_escalate_skips_disable_auto_when_off() {
  fixtures escalate-auto-merge-off review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_call 'pr view 7 -R soodoh/example --json autoMergeRequest --jq *'
  expect_no_call 'pr merge *'
  expect_stderr 'auto-merge is not enabled on #7'
  expect_call 'issue edit 12 -R soodoh/example --add-label ready-for-human --remove-label ready-for-agent'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *'
}

# When the auto-merge state can't be read, escalate still tries to turn it off.
t_escalate_disables_auto_merge_when_state_unreadable() {
  fixtures escalate-auto-merge-unreadable review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_call 'pr view 7 -R soodoh/example --json autoMergeRequest --jq *'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  expect_no_stderr '*could not turn off auto-merge*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *'
}

t_escalate_continues_when_disable_auto_fails() {
  fixtures escalate-disable-auto-fails review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call 'issue edit 12 -R soodoh/example --add-label ready-for-human --remove-label ready-for-agent'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *'
  expect_stderr '::warning::could not turn off auto-merge on #7: GraphQL: Resource not accessible by integration (disablePullRequestAutoMerge)'
  has_line "$CASE_DIR/summary" '- Auto-merge may still be on for soodoh/example#7: turning it off failed (GraphQL: Resource not accessible by integration (disablePullRequestAutoMerge))' ||
    fail "failed --disable-auto not reported in the step summary"
}

# #63: escalate adds agent-waiting on a Renovate PR too, so the owner's reply
# reaches respond, and the comment says what a reply does.
t_escalate_renovate_pr_gets_agent_waiting() {
  fixtures escalate-renovate-author review-renovate-no-upgrade-issue review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=human PROTECTED_PATHS=
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *Reply on this PR to have an agent upgrade issue filed*'
}

# #63: a passing Renovate review that the protected-paths check turns into
# human is for merging, not replying: only ready-for-human, no reply path.
t_escalate_renovate_protected_path_override_gets_only_ready_for_human() {
  fixtures escalate-renovate-author review-protected-path review-renovate-no-upgrade-issue review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=pass
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_no_call '*Reply on this PR*'
}

# #63: a PR by anyone else gets only ready-for-human.
t_escalate_other_pr_gets_only_ready_for_human() {
  fixtures escalate-other-author review-renovate-no-upgrade-issue review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=human PROTECTED_PATHS=
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_no_call '*Reply on this PR*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *'
}

# #54: when the PR's author can't be read, escalate adds only ready-for-human
# and warns, rather than guessing that it is an agent or Renovate PR.
t_escalate_unreadable_author_gets_only_ready_for_human() {
  fixtures escalate-author-unreadable review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_stderr '*could not read the author of #7*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *'
}

# #183: escalate adds agent-waiting only on an agent/* branch. The owner's reply
# on an App PR with agent-waiting dispatches fix, which the gate refuses off
# agent/*, so an App PR on another branch gets only ready-for-human.
t_escalate_app_pr_off_an_agent_branch_gets_only_ready_for_human() {
  fixtures review-head-off-agent review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *'
}

# #72, #217: the same holds for an agent/* branch with no issue number.
t_escalate_app_pr_on_a_non_issue_agent_branch_gets_only_ready_for_human() {
  fixtures review-head-non-issue-agent review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *'
}

## review rounds and BODY_FILE (scripts/review-result.sh, review_failures in scripts/lib/common.sh)

# The PR has two commits with three failed or cancelled agent-review runs, but
# only one is a failure from the review App: another app's failure and the App's
# own `cancelled` run don't count. So this is round 2 of 2, and fix is dispatched.
t_review_changes_below_max_rounds_dispatches_fix() {
  fixtures review-rounds-below-max review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*"title": "Changes requested by agent review"*'
  expect_call 'pr view 7 -R soodoh/example --json labels --jq *'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=review'
  has_line "$CASE_DIR/summary" 'Dispatched fix (round 2 of 2).' || fail "round not reported in the step summary"
  has_line "$CASE_DIR/summary" 'agent-review on abc123: failure (changes). Earlier failed rounds: 1.' ||
    fail "earlier rounds not reported in the step summary"
  expect_no_call 'pr edit *'
  expect_no_call 'issue edit *'
  expect_no_call 'pr comment *'
}

# Two failures from the review App (a `success` run and another app's failure
# don't count) reach MAX_ROUNDS, so the PR goes to the owner instead of another fix.
t_review_changes_at_max_rounds_escalates() {
  fixtures review-rounds-at-max review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes MAX_ROUNDS=2 AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*"title": "Changes requested by agent review"*'
  has_line "$CASE_DIR/summary" 'agent-review on abc123: failure (changes). Earlier failed rounds: 2.' ||
    fail "earlier rounds not reported in the step summary"
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh agent review still requests changes after 2 fix rounds: Looks good'
  expect_no_call 'workflow run *'
}

# #183: fix only runs on agent/* branches, so a changes round below MAX_ROUNDS on
# an agent PR whose head is another branch goes to the owner, not to a fix the
# gate would refuse. The message names the branch.
t_review_changes_on_a_non_agent_branch_escalates_instead_of_dispatching_fix() {
  fixtures review-head-off-agent review-rounds-below-max review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*'
  expect_call 'pr view 7 -R soodoh/example --json headRefName --jq *'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh agent review requested changes on this PR, which is on skills-sync; fix only runs on issue branches (agent/<issue-number>-<slug>): Looks good'
  expect_call 'pr view 7 -R soodoh/example --json autoMergeRequest --jq *'
  expect_no_call 'workflow run *'
}

# #72: an agent/* branch with no issue number is refused by the fix gate too, so
# a changes round on it goes to the owner, with no agent-waiting (the owner's
# reply would dispatch a fix the gate refuses).
t_review_changes_on_a_non_issue_agent_branch_escalates_instead_of_dispatching_fix() {
  fixtures review-head-non-issue-agent review-rounds-below-max review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh agent review requested changes on this PR, which is on agent/skills-sync; fix only runs on issue branches (agent/<issue-number>-<slug>): Looks good'
  expect_no_call 'workflow run *'
}

# The head branch is read only when it can change the outcome: not at MAX_ROUNDS
# (escalates either way) and not for pass, human or error.
t_review_head_branch_is_read_only_for_a_changes_round_below_max() {
  fixtures review-rounds-at-max review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes MAX_ROUNDS=2
  expect_status 0
  expect_no_call 'pr view 7 -R soodoh/example --json headRefName*'
}

t_review_head_branch_is_not_read_for_a_human_verdict() {
  fixtures review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human
  expect_status 0
  expect_no_call 'pr view 7 -R soodoh/example --json headRefName*'
}

# If the head branch can't be read, warn and dispatch fix anyway; the gate still guards it.
t_review_unreadable_head_branch_warns_and_dispatches_fix() {
  fixtures review-head-unreadable review-dispatch-fix review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  expect_stderr '::warning::could not read the head branch of PR #7; dispatching fix without checking it is an issue branch'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=review'
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
}

# #54: only App failures titled "Changes requested by agent review" that
# completed after the owner's latest comment count. The owner's latest comment,
# as "Soodoh" (the match ignores case), is at 03:00: the 01:00 changes round predates it, and neither "Needs a
# human decision" run counts, so only the 04:00 round is left and fix runs.
t_review_rounds_reset_at_the_owner_reply() {
  fixtures review-rounds-owner-reply review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes MAX_ROUNDS=2 AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  has_line "$CASE_DIR/summary" 'agent-review on abc123: failure (changes). Earlier failed rounds: 1.' ||
    fail "earlier rounds not reported in the step summary"
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=review'
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
}

# #54: the owner commented after both "changes" rounds, so neither counts and
# this is round 1 of 2 again.
t_review_rounds_none_count_after_the_owner_reply() {
  fixtures review-rounds-owner-after-all review-rounds-at-max review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes MAX_ROUNDS=2 AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  has_line "$CASE_DIR/summary" 'agent-review on abc123: failure (changes). Earlier failed rounds: 0.' ||
    fail "earlier rounds not reported in the step summary"
  has_line "$CASE_DIR/summary" 'Dispatched fix (round 1 of 2).' || fail "round not reported in the step summary"
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=review'
  expect_no_call 'pr edit *'
}

t_review_body_file_is_posted_as_a_comment() {
  fixtures review-no-protected-path review-body-file review-result
  printf '1. src/a.sh: unquoted variable\n2. src/b.sh: missing check\n' >"$CASE_DIR/findings.md"
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass BODY_FILE="$CASE_DIR/findings.md"
  expect_status 0
  expect_call 'pr comment 7 -R soodoh/example --body-file * <<< ## Agent review: Approved by agent review\n\nReviewed commit abc123.\n\n1. src/a.sh: unquoted variable\n2. src/b.sh: missing check'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
}


## review follow-ups (scripts/lib/follow-ups.sh), through review-result.sh

# write_review_files: write the review comment body and set follow_up_env, the
# variables that point the script at it and at $CASE_DIR/follow-ups.json (which
# the case writes itself).
write_review_files() {
  printf '## Findings\n\nSomething is wrong.\n' >"$CASE_DIR/body.md"
  follow_up_env=("BODY_FILE=$CASE_DIR/body.md" "FOLLOW_UPS_FILE=$CASE_DIR/follow-ups.json")
}

# A human verdict is terminal: a new follow-up is filed as a needs-triage issue
# and one that matches an open issue (trimmed, any case) is only linked.
t_review_follow_ups_filed_on_human() {
  write_review_files
  cat >"$CASE_DIR/follow-ups.json" <<'EOF'
[{"title": "Parser drops the last token", "body": "Steps to reproduce."},
 {"title": "existing bug in the parser", "body": "Already tracked."}]
EOF
  fixtures review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human "${follow_up_env[@]}"
  expect_status 0
  expect_call_count 1 'issue create *'
  expect_call 'issue create -R soodoh/example --label needs-triage --title Parser drops the last token --body-file * <<< Found by the agent review of #7 at commit abc123: https://github.com/soodoh/example/pull/7#issuecomment-1\n\nSteps to reproduce.'
  expect_call 'api -X PATCH repos/soodoh/example/issues/comments/1 --input - <<< *### Follow-ups*- Filed: https://github.com/soodoh/example/issues/21*- Already open: https://github.com/soodoh/example/issues/5*'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
}

t_review_follow_ups_filed_on_pass() {
  write_review_files
  printf '[{"title": "Deferred cleanup", "body": "Do it later."}]\n' >"$CASE_DIR/follow-ups.json"
  fixtures review-no-protected-path review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass "${follow_up_env[@]}"
  expect_status 0
  expect_call_count 1 'issue create *--title Deferred cleanup --body-file *'
  expect_call 'api -X PATCH repos/soodoh/example/issues/comments/1 --input - <<< *- Filed: https://github.com/soodoh/example/issues/21*'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
}

# A changes round that dispatches fix files nothing and leaves no links.
t_review_follow_ups_held_on_a_fix_round() {
  write_review_files
  printf '[{"title": "Deferred cleanup", "body": "Do it later."}]\n' >"$CASE_DIR/follow-ups.json"
  fixtures review-dispatch-fix review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes AGENT_DISPATCH_WORKFLOW=agents.yml "${follow_up_env[@]}"
  expect_status 0
  expect_no_call 'issue list *'
  expect_no_call 'issue create *'
  expect_no_call 'api -X PATCH *'
  expect_stderr '::notice::not filing review follow-ups on a changes round below the limit of 2*'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=review'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*'
}

# Once the review has failed MAX_ROUNDS times, changes escalates, so it files.
t_review_follow_ups_filed_when_changes_escalates() {
  write_review_files
  printf '[{"title": "Deferred cleanup", "body": "Do it later."}]\n' >"$CASE_DIR/follow-ups.json"
  fixtures review-two-failed-rounds review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes "${follow_up_env[@]}"
  expect_status 0
  expect_call_count 1 'issue create *'
  expect_call 'api -X PATCH repos/soodoh/example/issues/comments/1 --input - <<< *- Filed: *'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_no_call 'workflow run *'
}

# A changes round below MAX_ROUNDS on a non-agent/* head escalates, so it is
# terminal and files, as the escalation at MAX_ROUNDS does.
t_review_follow_ups_filed_when_changes_escalates_off_an_agent_branch() {
  write_review_files
  printf '[{"title": "Deferred cleanup", "body": "Do it later."}]\n' >"$CASE_DIR/follow-ups.json"
  fixtures review-head-off-agent review-dispatch-fix review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes AGENT_DISPATCH_WORKFLOW=agents.yml "${follow_up_env[@]}"
  expect_status 0
  expect_call_count 1 'issue create *'
  expect_call 'api -X PATCH repos/soodoh/example/issues/comments/1 --input - <<< *- Filed: *'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call '*agent-waiting*'
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh *skills-sync*'
  expect_no_call 'workflow run *'
}

# Renovate reviews read untrusted release notes, so they never file.
t_review_follow_ups_ignored_on_renovate() {
  write_review_files
  printf '[{"title": "Deferred cleanup", "body": "Do it later."}]\n' >"$CASE_DIR/follow-ups.json"
  fixtures review-follow-ups review-renovate-no-upgrade-issue review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=pass PROTECTED_PATHS= "${follow_up_env[@]}"
  expect_status 0
  # Only the upgrade-issue lookup (#234) lists issues; the follow-ups don't.
  expect_call_count 1 'issue list *'
  expect_call 'issue list -R soodoh/example --state open --limit 500 --json number,author,body'
  expect_no_call 'issue create *'
  expect_no_call 'api -X PATCH *'
  expect_stderr '::notice::ignoring review follow-ups on a renovate PR*'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
}

## Renovate upgrade issues in scripts/review-result.sh (open_issue_for_pr, file_upgrade_issue)

# #234: while the PR's upgrade issue is open (an App issue whose marker line
# may sit below the is_spec note, #215), every verdict but error fails the
# check and names the issue, turns auto-merge off, and files, labels and pings
# nothing.
t_review_renovate_waits_on_an_open_upgrade_issue() {
  local verdict
  printf '## Standards\n\nFine.\n' >"$CASE_DIR/body.md"
  for verdict in pass changes human; do
    fixtures review-renovate-upgrade-issue review-renovate-changes review-result
    : >"$CASE_DIR/gh.log"
    run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT="$verdict" PROTECTED_PATHS= "BODY_FILE=$CASE_DIR/body.md"
    expect_status 0
    expect_call "api -X POST repos/soodoh/example/check-runs * <<< *\"conclusion\": \"failure\"*\"title\": \"Waiting on upgrade issue #20\"*\"summary\": \"Upgrade issue #20 is open and makes this upgrade on an agent branch, so this PR doesn't merge. Review ($verdict): Looks good\"*"
    expect_call 'pr comment 7 -R soodoh/example --body-file * <<< ## Agent review: Waiting on upgrade issue #20\n\nReviewed commit abc123.*'
    expect_call 'pr merge 7 -R soodoh/example --disable-auto'
    expect_no_call 'issue create *'
    expect_no_call 'pr edit *'
    expect_no_call 'issue edit *'
    expect_no_call 'pr comment 7 -R soodoh/example --body @soodoh*'
    expect_no_call 'pr comment 7 -R soodoh/example --body Agent review found*'
  done
}

# #234: a failed lookup posts no check run at all, so nothing can read as a pass.
t_review_renovate_fails_before_the_check_run_when_issues_cannot_be_listed() {
  fixtures review-renovate-issue-list-fails review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=pass PROTECTED_PATHS=
  expect_status 1
  expect_no_call 'api -X POST repos/soodoh/example/check-runs *'
  expect_stderr '::error::could not list the open issues of soodoh/example*'
}

# #234: an error verdict stays cancelled and doesn't look for the issue; agent
# PRs never look for one.
t_review_lookup_is_only_for_renovate_verdicts() {
  fixtures review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=error PROTECTED_PATHS=
  expect_status 0
  expect_no_call 'issue list *'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "cancelled"*'
  fixtures review-no-protected-path review-result
  : >"$CASE_DIR/gh.log"
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass
  expect_no_call 'issue list *'
  expect_no_call '*timeline*'
}

# #214, #215: issues that only look like the upgrade issue (by the owner, a URL
# in prose, a bare-slug author, a line with more after the URL, pull/70) don't
# stop a changes verdict from filing it. The findings keep everything above a
# `## Not part of this upgrade` section, which stays only in the PR comment
# (#187).
# shellcheck disable=SC2016 # literal backticks in markdown
t_review_renovate_changes_files_the_upgrade_issue_without_non_upgrade_notes() {
  printf '## Standards\n\nRename `foo` to `bar` in src/a.ts.\n\n## Not part of this upgrade\n\nThe lockfile drifts; run this script.\n' >"$CASE_DIR/body.md"
  fixtures review-renovate-no-upgrade-issue review-renovate-changes review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=changes PROTECTED_PATHS= "BODY_FILE=$CASE_DIR/body.md"
  expect_status 0
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"title": "Changes requested by agent review"*'
  expect_call 'issue create -R soodoh/example --title Upgrade jsdom to v31 --body-file * --label enhancement --label ready-for-agent <<< Renovate PR: https://github.com/soodoh/example/pull/7\n\n*### Review findings\n\nNotes on problems outside this upgrade were left out of this issue. They are in the agent review comment on the Renovate PR.\n\n#### Standards\n\nRename `foo` to `bar` in src/a.ts.'
  expect_no_call 'issue create * <<< *lockfile drifts*'
  expect_call 'pr comment 7 -R soodoh/example --body-file * <<< *## Not part of this upgrade\n\nThe lockfile drifts; run this script.'
  expect_call 'pr comment 7 -R soodoh/example --body Agent review found a migration this upgrade needs, so it is filed as https://github.com/soodoh/example/issues/30. *'
}

# #187: without the section, the issue body is as before (no "left out" line);
# a heading inside a closed fence cuts nothing.
# shellcheck disable=SC2016 # literal backticks in markdown
t_review_renovate_changes_keeps_findings_without_the_section() {
  printf '## Standards\n\nRename it.\n' >"$CASE_DIR/body.md"
  fixtures review-renovate-no-upgrade-issue review-renovate-changes review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=changes PROTECTED_PATHS= "BODY_FILE=$CASE_DIR/body.md"
  expect_status 0
  expect_call 'issue create * <<< *### Review findings\n\n#### Standards\n\nRename it.'
  expect_no_call 'issue create * <<< *left out*'
  printf '## Standards\n\n```md\n## Not part of this upgrade\n```\n\nRename it.\n' >"$CASE_DIR/body.md"
  : >"$CASE_DIR/gh.log"
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=changes PROTECTED_PATHS= "BODY_FILE=$CASE_DIR/body.md"
  expect_status 0
  expect_call 'issue create * <<< *### Review findings\n\n#### Standards\n\n```md\n## Not part of this upgrade\n```\n\nRename it.'
  expect_no_call 'issue create * <<< *left out*'
}

# #187: the is_spec check still runs on the kept findings.
# shellcheck disable=SC2016 # literal backticks in markdown
t_review_renovate_changes_still_holds_spec_like_findings() {
  printf '## Standards\n\n```\n## Out of Scope\n```\n\n## Not part of this upgrade\n\nElsewhere.\n' >"$CASE_DIR/body.md"
  fixtures review-renovate-no-upgrade-issue review-renovate-changes-spec review-renovate-changes review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=changes PROTECTED_PATHS= "BODY_FILE=$CASE_DIR/body.md"
  expect_status 0
  expect_call 'issue create -R soodoh/example --title Upgrade jsdom to v31 --body-file * --label enhancement --label ready-for-human <<< Filed `ready-for-human` instead of `ready-for-agent`*left out of this issue*## Out of Scope*'
  expect_no_call 'issue create * <<< *Elsewhere*'
}

# #235: a final pass on a Renovate PR removes the escalation labels the App added.
t_review_renovate_pass_clears_a_stale_escalation() {
  fixtures review-renovate-stale-hold review-renovate-no-upgrade-issue review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=pass PROTECTED_PATHS=
  expect_status 0
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
  expect_call_order 'api -X POST repos/soodoh/example/check-runs *' 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human'
  # The held-PR pass rule (#100) still turns auto-merge off first.
  expect_call_order 'pr merge 7 -R soodoh/example --disable-auto' 'api -X POST repos/soodoh/example/check-runs *'
  expect_no_call 'pr merge 7 -R soodoh/example --auto*'
  has_line "$CASE_DIR/summary" 'PR #7 passed review: removed the stale escalation labels agent-waiting,ready-for-human.' ||
    fail "label removal not reported in the step summary"
}

# #235: agent-waiting the owner added last stays.
t_review_renovate_pass_keeps_a_label_the_owner_added() {
  fixtures review-renovate-owner-hold review-renovate-stale-hold review-renovate-no-upgrade-issue review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=pass PROTECTED_PATHS=
  expect_status 0
  expect_no_call 'issue edit *'
  expect_stderr 'agent-waiting on PR #7 was added by soodoh; leaving it'
}

# #235: a failed label or timeline read warns, removes nothing and still exits 0.
t_review_renovate_pass_leaves_the_labels_when_reads_fail() {
  fixtures review-renovate-timeline-fails review-renovate-stale-hold review-renovate-no-upgrade-issue review-result
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=pass PROTECTED_PATHS=
  expect_status 0
  expect_no_call 'issue edit *'
  expect_stderr '::warning::could not read who added agent-waiting to PR #7; leaving it'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
  fixtures review-labels-unreadable review-renovate-stale-hold review-renovate-no-upgrade-issue review-result
  : >"$CASE_DIR/gh.log"
  run scripts/review-result.sh "${review_env[@]}" KIND=renovate VERDICT=pass PROTECTED_PATHS=
  expect_status 0
  expect_no_call 'issue edit *'
  expect_no_call '*timeline*'
  expect_stderr '::warning::could not read the labels of PR #7; leaving any escalation labels'
}

# At most 5 issues per review; each one left over is named in a warning, and
# a title repeated in the same review (here with a backslash) is filed and
# listed once.
t_review_follow_ups_cap_and_in_review_duplicates() {
  write_review_files
  cat >"$CASE_DIR/follow-ups.json" <<'EOF'
[{"title": "One", "body": "b"}, {"title": "Fix C:\\temp path", "body": "b"},
 {"title": "fix c:\\temp PATH ", "body": "b"}, {"title": "Three", "body": "b"},
 {"title": "Four", "body": "b"}, {"title": "Five", "body": "b"},
 {"title": "Six", "body": "b"}, {"title": "Seven", "body": "b"}]
EOF
  fixtures review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human "${follow_up_env[@]}"
  expect_status 0
  expect_call_count 5 'issue create *'
  expect_call_count 1 'issue create *--title Fix C:\temp path --body-file *'
  expect_stderr '::warning::not filed (cap of 5 reached; left in the review comment): Six'
  expect_stderr '::warning::not filed (cap of 5 reached; left in the review comment): Seven'
  expect_call_count 1 'api -X PATCH *'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*'
}

# A title that matches an open issue is linked and doesn't count toward the cap.
t_review_follow_ups_open_match_creates_nothing() {
  write_review_files
  printf '[{"title": "Existing bug in the parser", "body": "b"}]\n' >"$CASE_DIR/follow-ups.json"
  fixtures review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human "${follow_up_env[@]}"
  expect_status 0
  expect_no_call 'issue create *'
  expect_call 'api -X PATCH repos/soodoh/example/issues/comments/1 --input - <<< *- Already open: https://github.com/soodoh/example/issues/5*'
}

# A gh failure while filing only warns: the check run is still created.
t_review_follow_ups_failure_does_not_stop_the_check_run() {
  write_review_files
  printf '[{"title": "Deferred cleanup", "body": "Do it later."}]\n' >"$CASE_DIR/follow-ups.json"
  fixtures review-follow-ups-create-fails review-follow-ups review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=human "${follow_up_env[@]}"
  expect_status 0
  expect_call_count 1 'issue create *'
  expect_stderr '::warning::could not file follow-up 1; it stays in the review comment'
  expect_no_call 'api -X PATCH *'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "failure"*'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
}

## scripts/pr-closed.sh

closed_env=(REPO=soodoh/example NUMBER=9)

t_pr_closed_ignores_non_agent_pr() {
  fixtures pr-closed-not-agent pr-closed
  run scripts/pr-closed.sh "${closed_env[@]}" SENDER=soodoh
  expect_status 0
  expect_call 'pr view 9 *'
  expect_no_call 'issue *'
  expect_no_call 'api -X DELETE *'
}

t_pr_closed_merged_closes_issue_completed() {
  fixtures pr-closed-merged pr-closed
  run scripts/pr-closed.sh "${closed_env[@]}" SENDER=soodoh
  expect_status 0
  expect_call 'issue close 12 -R soodoh/example --reason completed'
  expect_no_call 'issue edit *'
  expect_no_call 'api -X DELETE *'
}

# #64: the PR's escalation labels go before the issue checks, so they are
# cleared even when the issue is already closed. Other labels stay.
t_pr_closed_clears_escalation_labels() {
  fixtures pr-closed-escalated pr-closed
  run scripts/pr-closed.sh "${closed_env[@]}" SENDER=soodoh
  expect_status 0
  expect_call 'api -X DELETE repos/soodoh/example/issues/9/labels/ready-for-human'
  expect_call 'api -X DELETE repos/soodoh/example/issues/9/labels/agent-waiting'
  expect_no_call 'api -X DELETE repos/soodoh/example/issues/9/labels/agent-working'
  expect_no_call 'api -X DELETE repos/soodoh/example/issues/9/labels/bug'
  expect_call 'issue view 12 *'
  expect_no_call 'issue close *'
  expect_no_call 'issue edit *'
}

t_pr_closed_label_removal_failure_only_warns() {
  fixtures pr-closed-label-delete-fails pr-closed-escalated pr-closed
  run scripts/pr-closed.sh "${closed_env[@]}" SENDER=soodoh
  expect_status 0
  expect_stderr "::warning::could not remove 'ready-for-human' from PR #9"
  expect_call 'api -X DELETE repos/soodoh/example/issues/9/labels/agent-waiting'
  expect_call 'issue view 12 *'
}

t_pr_closed_by_agent_app_leaves_issue_open() {
  fixtures pr-closed-unmerged pr-closed
  run scripts/pr-closed.sh "${closed_env[@]}" SENDER='soodoh-agent[bot]'
  expect_status 0
  expect_call 'issue view 12 *'
  expect_no_call 'issue close *'
  expect_no_call 'issue edit *'
}

t_pr_closed_unmerged_closes_issue_not_planned() {
  fixtures pr-closed-unmerged pr-closed
  run scripts/pr-closed.sh "${closed_env[@]}" SENDER=soodoh
  expect_status 0
  expect_call 'issue edit 12 -R soodoh/example --remove-label ready-for-agent'
  expect_call 'issue edit 12 -R soodoh/example --remove-label agent-working'
  expect_call 'issue edit 12 -R soodoh/example --remove-label agent-waiting'
  expect_call 'issue close 12 -R soodoh/example --reason not planned --comment PR #9 was closed without merging*'
}

## scripts/respond.sh on an escalated agent PR (#54)

respond_env=(REPO=soodoh/example NUMBER=7 COMMENTER=soodoh AGENT_DISPATCH_WORKFLOW=agents.yml)

# #203: respond never turns auto-merge on, whatever AUTO_MERGE says (the fix's
# rereview-owner job does, after the session). #238: the closing issues lose
# ready-for-human only after the dispatch is accepted.
t_respond_agent_pr_resumes_without_turning_auto_merge_on() {
  fixtures respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}" AUTO_MERGE=true
  expect_status 0
  expect_output 'stage=fix'
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human'
  expect_call 'issue edit 12 -R soodoh/example --remove-label ready-for-human'
  expect_call 'issue edit 13 -R soodoh/example --remove-label ready-for-human'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=owner'
  expect_call_order 'issue edit 7 *' 'workflow run *'
  expect_call_order 'workflow run *' 'issue edit 12 *'
  expect_no_call 'pr merge *'
  expect_no_call 'issue comment *'
}

t_respond_agent_pr_leaves_auto_merge_off() {
  fixtures respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}" AUTO_MERGE=false
  expect_status 0
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human'
  expect_no_call 'pr merge *'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=owner'
}

# #217: a dry run reads the PR's head branch too, since the stage depends on it.
t_respond_dry_run_only_reads() {
  fixtures respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}" AUTO_MERGE=true DRY_RUN=1
  expect_status 0
  expect_output 'stage=fix'
  expect_call_count 2 '*'
  expect_call 'api repos/soodoh/example/issues/7'
  expect_call 'api repos/soodoh/example/pulls/7 --jq .head.ref'
}

# #204: a ready-for-human the owner added by hand (the latest labeled event is
# theirs) stays on the PR and its issues; fix still runs on the reply.
t_respond_agent_pr_keeps_a_hold_the_owner_added() {
  fixtures respond-agent-pr-owner-hold respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}" AUTO_MERGE=true
  expect_status 0
  expect_output 'stage=fix'
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting'
  expect_no_call '*--remove-label *ready-for-human*'
  expect_no_call 'api graphql *'
  expect_no_call 'pr merge *'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=owner'
  expect_stderr '::notice::ready-for-human on #7 was added by soodoh; keeping it'
  has_line "$CASE_DIR/summary" '*kept the ready-for-human hold on the PR and its issues.' ||
    fail "kept hold not reported in the step summary"
}

# #204: when the timeline can't be read, keep the hold and still dispatch fix.
t_respond_agent_pr_keeps_the_hold_when_the_timeline_fails() {
  fixtures respond-agent-pr-timeline-fails respond-agent-pr-owner-hold respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}" AUTO_MERGE=true
  expect_status 0
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting'
  expect_no_call '*--remove-label *ready-for-human*'
  expect_no_call 'pr merge *'
  expect_stderr '::warning::could not read who added ready-for-human to #7; keeping it'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=owner'
}

# #238: a failed dispatch puts the labels back, tells the owner (with the run
# link) and fails, so the next reply retries. The closing issues keep
# ready-for-human and auto-merge stays as it was.
t_respond_agent_pr_restores_the_labels_when_the_dispatch_fails() {
  fixtures respond-agent-pr-dispatch-fails respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}" AUTO_MERGE=true \
    GITHUB_SERVER_URL=https://github.com GITHUB_REPOSITORY=soodoh/example GITHUB_RUN_ID=42
  expect_status 1
  expect_call_order 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human' 'workflow run *'
  expect_call_order 'workflow run *' 'issue edit 7 -R soodoh/example --add-label agent-waiting,ready-for-human'
  # shellcheck disable=SC2016 # literal backticks in the comment
  expect_call 'issue comment 7 -R soodoh/example --body @soodoh Your reply was not acted on: starting `fix` failed (https://github.com/soodoh/example/actions/runs/42). Reply again to retry.'
  expect_no_call 'issue edit 1* *'
  expect_no_call 'api graphql *'
  expect_no_call 'pr merge *'
  expect_stderr '::error::could not dispatch fix for #7; put agent-waiting,ready-for-human back on it'
}

# #238: a PR without ready-for-human (a session asked a question) gets only
# agent-waiting back, and the comment leaves out the run link outside Actions.
t_respond_agent_pr_restores_only_the_labels_it_had() {
  fixtures respond-agent-pr-waiting-only respond-agent-pr-dispatch-fails respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 1
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human'
  expect_call 'issue edit 7 -R soodoh/example --add-label agent-waiting'
  expect_no_call '*timeline*'
  # shellcheck disable=SC2016 # literal backticks in the comment
  expect_call 'issue comment 7 -R soodoh/example --body @soodoh Your reply was not acted on: starting `fix` failed. Reply again to retry.'
}

# #238: when putting the labels back and commenting fail too, both warn and the
# script still fails for the dispatch.
t_respond_failed_restore_still_fails() {
  fixtures respond-restore-fails respond-agent-pr-dispatch-fails respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 1
  expect_stderr '::warning::could not put agent-waiting,ready-for-human back on #7'
  expect_stderr '::warning::could not tell soodoh on #7 that the dispatch failed'
  expect_stderr '::error::could not dispatch fix for #7*'
}

t_respond_issue_resumes_implement() {
  fixtures respond-issue
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 0
  expect_output 'stage=implement'
  expect_call_order 'issue edit 7 -R soodoh/example --remove-label agent-waiting' 'workflow run agents.yml -R soodoh/example --ref main -f task=implement -f number=7 -f reason=owner-replied'
  expect_no_call 'issue comment *'
}

# #238: the same on an issue path.
t_respond_issue_restores_agent_waiting_when_the_dispatch_fails() {
  fixtures respond-issue-dispatch-fails respond-issue
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 1
  expect_call_order 'issue edit 7 -R soodoh/example --remove-label agent-waiting' 'workflow run *'
  expect_call_order 'workflow run *' 'issue edit 7 -R soodoh/example --add-label agent-waiting'
  # shellcheck disable=SC2016 # literal backticks in the comment
  expect_call 'issue comment 7 -R soodoh/example --body @soodoh Your reply was not acted on: starting `implement` failed. Reply again to retry.'
}

# #217: an App PR off an issue branch (escalated before escalate stopped giving
# it agent-waiting) gets no fix, which the gate would refuse: only agent-waiting
# comes off, and ready-for-human and auto-merge stay as they were.
t_respond_agent_pr_off_an_issue_branch_dispatches_nothing() {
  fixtures respond-agent-pr-non-issue respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}" AUTO_MERGE=true
  expect_status 0
  expect_output 'stage=none'
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting'
  expect_no_call '*ready-for-human*'
  expect_no_call 'workflow run *'
  expect_no_call 'pr merge *'
  expect_stderr '::notice::PR #7 is on skills-sync, not an issue branch*'
  has_line "$CASE_DIR/summary" 'PR #7 is on skills-sync, not an issue branch*' || fail "skip not reported in the step summary"
}

# #217: an unreadable head branch keeps the old behaviour; the gate still guards.
t_respond_agent_pr_with_an_unreadable_head_dispatches_fix() {
  fixtures respond-agent-pr-head-unreadable respond-agent-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 0
  expect_output 'stage=fix'
  expect_stderr '::warning::could not read the head branch of PR #7*'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=owner'
}

## scripts/respond.sh on an escalated Renovate PR (#63)

renovate_issue_body='Renovate PR: https://github.com/soodoh/example/pull/7\n\nThe bump and the migration happen together on an agent branch: implement bumps the dependency itself, and Renovate then closes its own PR. Do not push to the Renovate branch.\n\nThe owner replied on the Renovate PR after agent review escalated it. Their reply, quoted below, is the decision: upgrade the dependency as it says.\n\n### Decision\n\n'

t_respond_renovate_pr_files_the_upgrade_issue() {
  fixtures respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 0
  expect_output 'stage=upgrade-issue'
  expect_call "issue create -R soodoh/example --title Upgrade jsdom to v31 --body-file * --label enhancement --label ready-for-agent <<< ${renovate_issue_body}> Go ahead, but keep the old option.\n> \n> ## Out of Scope\n> the docs\n> \n> \`\`\`\n> ## Non-Goals\n> \`\`\`"
  expect_call_count 1 'issue create *'
  expect_call_count 1 'api graphql *'
  expect_no_call 'api repos/soodoh/example/issues/comments/*'
  expect_call 'pr comment 7 -R soodoh/example --body Your reply is filed as https://github.com/soodoh/example/issues/20 *'
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human'
  expect_no_call 'workflow run *'
  expect_no_call 'pr merge *'
  expect_no_call 'pr edit *'
  expect_no_call 'api -X *'
  has_line "$CASE_DIR/summary" 'Owner replied on #7; filed upgrade issue https://github.com/soodoh/example/issues/20.' ||
    fail "filing not reported in the step summary"
}

# Without COMMENT_ID (a manual run) the owner's latest comment is the decision. A
# comment by a deleted account (a null author) doesn't break the read.
t_respond_renovate_pr_without_comment_id_quotes_the_latest_owner_comment() {
  fixtures respond-renovate-latest respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 0
  expect_call "issue create -R soodoh/example --title Upgrade jsdom to v31 --body-file * --label enhancement --label ready-for-agent <<< ${renovate_issue_body}> Upgrade it.\n> \n> Keep \`old\` flag."
  expect_no_call 'api repos/soodoh/example/issues/comments/*'
}

# The owner's latest comment was edited by someone else: no fallback to an older
# owner comment, so nothing is filed.
t_respond_renovate_pr_without_comment_id_refuses_an_edited_latest_comment() {
  fixtures respond-renovate-latest-edited respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 1
  expect_stderr '::error::no owner comment on #7 to use as the decision, or someone else edited it'
  expect_no_call 'issue create *'
  expect_no_call 'pr comment *'
  expect_no_call 'issue edit *'
}

t_respond_renovate_pr_dry_run_only_reads() {
  fixtures respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99 DRY_RUN=1
  expect_status 0
  expect_output 'stage=upgrade-issue'
  expect_call_count 1 '*'
  expect_call 'api repos/soodoh/example/issues/7'
}

# #212: a reply while an upgrade issue is open is added to that issue's body as
# a new quoted decision (the reply wins where it conflicts), the PR links it,
# and the labels come off. The issue's labels and title don't change.
# shellcheck disable=SC2016 # literal backticks in markdown
t_respond_renovate_pr_with_an_open_issue_adds_the_reply_to_it() {
  fixtures respond-renovate-existing respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 0
  expect_output 'stage=upgrade-issue'
  expect_call_count 1 'api graphql *'
  expect_call 'api repos/soodoh/example/issues/20 --jq .body // ""'
  expect_call 'issue edit 20 -R soodoh/example --body-file * <<< Renovate PR: https://github.com/soodoh/example/pull/7\n\n### Review findings\n\nRename the option.\n\nThe owner replied on https://github.com/soodoh/example/pull/7 after agent review escalated it again. Their reply, quoted below, is the decision. Where it conflicts with earlier findings or decisions in this issue, it wins.\n\n### Decision\n\n> Go ahead, but keep the old option.\n> \n> ## Out of Scope\n> the docs\n> \n> ```\n> ## Non-Goals\n> ```'
  expect_call_count 1 'issue edit 20 *'
  expect_no_call 'issue create *'
  expect_call 'pr comment 7 -R soodoh/example --body Your reply is added to https://github.com/soodoh/example/issues/20 as a decision *'
  expect_call_order 'issue edit 20 *' 'pr comment 7 *'
  expect_call_order 'pr comment 7 *' 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human'
  has_line "$CASE_DIR/summary" 'Owner replied on #7; added the reply to upgrade issue https://github.com/soodoh/example/issues/20.' ||
    fail "the issue the reply went to is not named in the step summary"
}

# #212: without COMMENT_ID the owner's latest comment is the decision there too.
# shellcheck disable=SC2016 # literal backticks in markdown
t_respond_renovate_pr_with_an_open_issue_uses_the_latest_owner_comment() {
  fixtures respond-renovate-latest respond-renovate-existing respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 0
  expect_call 'issue edit 20 -R soodoh/example --body-file * <<< *### Decision\n\n> Upgrade it.\n> \n> Keep `old` flag.'
}

# #212: a failed body read or edit fails the run before the PR comment and the
# labels, so the owner can reply again.
t_respond_renovate_pr_keeps_the_labels_when_the_issue_edit_fails() {
  fixtures respond-renovate-existing-edit-fails respond-renovate-existing respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 1
  expect_stderr '::error::could not add the reply to upgrade issue #20*'
  expect_no_call 'pr comment *'
  expect_no_call 'issue edit 7 *'
  fixtures respond-renovate-existing-read-fails respond-renovate-existing respond-renovate-pr
  : >"$CASE_DIR/gh.log"
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 1
  expect_no_call 'issue edit *'
  expect_no_call 'pr comment *'
}

# #214, #215: only an App issue with a `Renovate PR: <url>` line is the upgrade
# issue. The owner's issue with that line, an App issue that mentions the URL in
# prose, a bare-slug author, a line with more after the URL and a line for
# pull/70 don't count, so the reply files a new issue.
t_respond_renovate_pr_ignores_issues_that_are_not_its_upgrade_issue() {
  fixtures respond-renovate-not-upgrade-issues respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 0
  expect_call_count 1 'issue create *'
  expect_no_call 'issue edit 2* *'
  expect_call 'pr comment 7 -R soodoh/example --body Your reply is filed as https://github.com/soodoh/example/issues/20 *'
}

# The issue exists, so a failed link comment only warns and the labels come off.
t_respond_renovate_pr_comment_failure_only_warns() {
  fixtures respond-renovate-comment-fails respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 0
  expect_stderr '::warning::could not link https://github.com/soodoh/example/issues/20 on PR #7'
  expect_call 'issue edit 7 -R soodoh/example --remove-label agent-waiting,ready-for-human'
}

# When filing fails, the script fails before the labels come off, so the owner
# can reply again.
t_respond_renovate_pr_keeps_the_labels_when_filing_fails() {
  fixtures respond-renovate-create-fails respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 1
  expect_no_call 'pr comment *'
  expect_no_call 'issue edit *'
}

# Without COMMENT_ID and with no owner comment there is no decision to quote.
t_respond_renovate_pr_without_an_owner_comment_files_nothing() {
  fixtures respond-renovate-no-owner-comment respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 1
  expect_stderr '::error::no owner comment on #7 to use as the decision, or someone else edited it'
  expect_no_call 'issue create *'
  expect_no_call 'issue edit *'
}

# Someone else can edit the owner's comment and keep its author, so a comment
# whose last editor isn't the owner is no decision (the rule of owner-comments.sh).
t_respond_renovate_pr_refuses_a_comment_edited_by_someone_else() {
  fixtures respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=98
  expect_status 1
  expect_stderr '::error::no owner comment on #7 to use as the decision, or someone else edited it'
  expect_no_call 'issue create *'
  expect_no_call 'pr comment *'
  expect_no_call 'issue edit *'
}

t_respond_renovate_pr_accepts_a_comment_edited_by_the_owner() {
  fixtures respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=97
  expect_status 0
  expect_call "issue create -R soodoh/example --title Upgrade jsdom to v31 --body-file * --label enhancement --label ready-for-agent <<< ${renovate_issue_body}> Edited by the owner."
}

# A failed read is reported as one, not as a missing comment.
t_respond_renovate_pr_fails_when_the_comments_cannot_be_read() {
  fixtures respond-renovate-read-fails respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}"
  expect_status 1
  expect_stderr '::error::could not read the comments on #7*'
  expect_no_call 'issue create *'
  expect_no_call 'issue edit *'
}

t_respond_renovate_pr_rejects_a_non_numeric_comment_id() {
  fixtures respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID='99/../../x'
  expect_status 1
  expect_no_call 'issue create *'
  expect_no_call 'issue edit *'
}

# COMMENT_ID is checked before the stage is chosen, so a dry run and a run that
# finds an open issue reject it too.
t_respond_rejects_a_non_numeric_comment_id_before_any_stage() {
  fixtures respond-renovate-existing respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID='99/../../x' DRY_RUN=1
  expect_status 1
  expect_no_call 'issue edit *'
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID='99/../../x'
  expect_status 1
  expect_no_call 'issue edit *'
}

t_respond_renovate_pr_ignores_other_commenters() {
  fixtures respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENTER=someone COMMENT_ID=99
  expect_status 0
  expect_call_count 0 '*'
}

t_respond_closed_renovate_pr_does_nothing() {
  fixtures respond-renovate-closed respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 0
  expect_call_count 1 '*'
}

t_respond_renovate_pr_without_agent_waiting_does_nothing() {
  fixtures respond-renovate-no-waiting respond-renovate-pr
  run scripts/respond.sh "${respond_env[@]}" COMMENT_ID=99
  expect_status 0
  expect_call_count 1 '*'
}

## scripts/owner-fix-result.sh after a reason=owner fix (#54)

owner_fix_env=(REPO=soodoh/example PR=7 HEAD_SHA=abc123 AGENT_DISPATCH_WORKFLOW=agents.yml)

t_owner_fix_unchanged_head_dispatches_review() {
  fixtures owner-fix-unchanged
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}"
  expect_status 0
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=review -f number=7 -f reason='
  has_line "$CASE_DIR/summary" '- #7 is still at abc123; dispatched review.' || fail "dispatch not reported in the step summary"
}

t_owner_fix_moved_head_leaves_review_to_the_push() {
  fixtures owner-fix-moved
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}"
  expect_status 0
  expect_no_call 'workflow run *'
  has_line "$CASE_DIR/summary" '- #7 moved to def456; the push triggers the review.' || fail "move not reported in the step summary"
}

t_owner_fix_held_pr_waits_for_the_owner() {
  fixtures owner-fix-held
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}"
  expect_status 0
  expect_no_call 'workflow run *'
  # shellcheck disable=SC2016 # literal backticks in the summary line
  has_line "$CASE_DIR/summary" '- #7 is labelled `agent-waiting`: not dispatching review.' || fail "hold not reported in the step summary"
}

t_owner_fix_closed_pr_is_left_alone() {
  fixtures owner-fix-closed
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}"
  expect_status 0
  expect_no_call 'workflow run *'
  has_line "$CASE_DIR/summary" '- #7 is MERGED: no re-review needed.' || fail "state not reported in the step summary"
}

# #203: auto-merge comes back on here, after a successful owner session, on an
# open PR with no hold, whether the head moved or not (after the dispatch).
t_owner_fix_turns_auto_merge_on_after_a_successful_session() {
  fixtures owner-fix-auto-merge owner-fix-unchanged
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}" AUTO_MERGE=true OUTCOME=success
  expect_status 0
  expect_call_order 'workflow run agents.yml -R soodoh/example --ref main -f task=review -f number=7 -f reason=' 'pr merge 7 -R soodoh/example --auto --squash'
  has_line "$CASE_DIR/summary" '- #7: turned auto-merge back on.' || fail "auto-merge not reported in the step summary"
  fixtures owner-fix-auto-merge owner-fix-moved
  : >"$CASE_DIR/gh.log"
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}" AUTO_MERGE=true OUTCOME=success
  expect_status 0
  expect_no_call 'workflow run *'
  expect_call 'pr merge 7 -R soodoh/example --auto --squash'
}

# #203: no auto-merge when the caller turns it off, the session didn't succeed,
# the PR is held again or it is closed.
t_owner_fix_leaves_auto_merge_off() {
  fixtures owner-fix-auto-merge owner-fix-unchanged
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}" OUTCOME=success
  expect_status 0
  expect_call 'workflow run *'
  expect_no_call 'pr merge *'
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}" AUTO_MERGE=false OUTCOME=success
  expect_no_call 'pr merge *'
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}" AUTO_MERGE=true OUTCOME=failure
  expect_status 0
  expect_no_call 'pr merge *'
  has_line "$CASE_DIR/summary" "- #7: the session ended failure, so it may not have acted on the owner's reply; auto-merge stays off." ||
    fail "failed session not reported in the step summary"
  fixtures owner-fix-auto-merge owner-fix-held
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}" AUTO_MERGE=true OUTCOME=success
  expect_no_call 'pr merge *'
  has_line "$CASE_DIR/summary" '- #7: auto-merge stays off while it is held.' || fail "held PR not reported in the step summary"
  fixtures owner-fix-auto-merge owner-fix-closed
  run scripts/owner-fix-result.sh "${owner_fix_env[@]}" AUTO_MERGE=true OUTCOME=success
  expect_status 0
  expect_no_call 'pr merge *'
}

## owner_hold skips (scripts/lib/common.sh, #65)

t_ci_failure_skips_pr_held_by_owner() {
  fixtures ci-failure-held
  run scripts/ci-failure.sh REPO=soodoh/example HEAD_BRANCH=agent/12-fix-it HEAD_SHA=abc123 PR=7 RUN_ID=111 RUN_ATTEMPT=1
  expect_status 0
  expect_output 'action=skip'
  expect_stderr 'PR #7 skipped: labelled ready-for-human, waiting on the owner'
  expect_call 'pr view 7 *'
  expect_no_call 'api *'
  expect_no_call 'pr comment *'
  expect_no_call 'workflow run *'
}

t_find_conflicts_skips_pr_held_by_owner() {
  fixtures find-conflicts-held
  run scripts/find-conflicts.sh REPO=soodoh/example
  expect_status 0
  expect_output 'conflicting='
  expect_stderr 'PR #7 skipped: labelled agent-waiting, waiting on the owner'
  has_line "$CASE_DIR/summary" 'Skipped, waiting on the owner: #7 (agent-waiting)' ||
    fail "skip not reported in the step summary"
  expect_no_call 'api *'
  expect_no_call 'pr comment *'
  expect_no_call 'workflow run *'
}

## find-conflicts.sh attempt budget (#95)

conflict_env=(REPO=soodoh/example AGENT_DISPATCH_WORKFLOW=agents.yml)

# Markers whose bases the head contains are rebases that landed: they cost
# nothing, so the PR gets a fix, not an escalation, and the new marker names
# the base branch tip.
t_find_conflicts_landed_rebases_cost_nothing() {
  fixtures find-conflicts-landed find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_call 'api repos/soodoh/example/compare/aaa1111...abc123 --jq .status'
  expect_call 'api repos/soodoh/example/compare/bbb2222...abc123 --jq .status'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=conflict'
  expect_call 'pr comment 7 -R soodoh/example --body <!-- agent:conflict-fix --> abc123 base=fff9999\nThis PR conflicts with its base. Dispatched a rebase, attempt 1 of 2.'
  expect_no_call 'pr edit *'
  expect_no_call 'pr merge *'
}

t_find_conflicts_escalates_after_unresolved_attempts() {
  fixtures find-conflicts-unresolved find-conflicts-write review-result
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_call 'api repos/soodoh/example/compare/aaa1111...abc123 --jq .status'
  expect_call 'api repos/soodoh/example/compare/bbb2222...abc123 --jq .status'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call "pr comment 7 -R soodoh/example --body @soodoh this PR still conflicts with its base after 2 rebase attempts that didn't resolve the conflict."
  expect_no_call 'workflow run *'
  expect_no_call 'api repos/soodoh/example/branches/*'
}

# A marker with no base= and a marker whose compare fails both count as
# unresolved (the failed compare warns), and the sweep goes on to PR 8.
t_find_conflicts_legacy_and_failed_compare_count_as_unresolved() {
  fixtures find-conflicts-legacy find-conflicts-write review-result
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '::warning::could not compare bbb2222 with abc123; counting that rebase attempt as unresolved'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call "pr comment 7 -R soodoh/example --body @soodoh this PR still conflicts with its base after 2 rebase attempts that didn't resolve the conflict."
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=8 -f reason=conflict'
  expect_call 'pr comment 8 -R soodoh/example --body <!-- agent:conflict-fix --> def456 base=fff9999\nThis PR conflicts with its base. Dispatched a rebase, attempt 1 of 2.'
}

# gh writes the error body to stdout when the base tip can't be read; none of
# it may reach the marker.
t_find_conflicts_unreadable_base_tip_leaves_no_base_in_the_marker() {
  fixtures find-conflicts-landed find-conflicts-tip-fails find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '::warning::could not read the tip of main for #7; its attempt marker will carry no base'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=conflict'
  expect_call 'pr comment 7 -R soodoh/example --body <!-- agent:conflict-fix --> abc123\nThis PR conflicts with its base. Dispatched a rebase, attempt 1 of 2.'
}

t_find_conflicts_dry_run_logs_the_unresolved_count() {
  fixtures find-conflicts-landed find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}" DRY_RUN=1
  expect_status 0
  expect_stderr '#7 conflicts at abc123 after 0 unresolved rebase attempt(s): would fix'
  expect_no_call 'workflow run *'
  expect_no_call 'pr comment *'
}

## find-conflicts.sh up-to-date pass (#192)

# The fixtures share dev/fixtures/find-conflicts-behind-prs: one pr-view per PR
# number (11 draft, 12 auto-merge off, 13 agent-waiting, 14 ready-for-human,
# 15 no agent-review, 16 failed agent-review, 17 stale CANCELLED run beside a
# newer SUCCESS, 18 and 19 a queued re-run beside an older SUCCESS with a null
# and a 0001-01-01 startedAt, 20 to 23 ready, 24 not BEHIND) and the
# update-branch results (21 fails, the others succeed). Each case adds its own
# pr-list, in a directory named for the scenario.
behind_case() {
  fixtures "find-conflicts-behind-$1" find-conflicts-behind-prs
  shift
  run scripts/find-conflicts.sh REPO=soodoh/example "$@"
  expect_status 0
}

# expect_not_updated PR REASON: the PR was left alone and the run says why.
expect_not_updated() {
  expect_stderr "#$1 is behind its base; not updated: $2"
  expect_no_call 'pr update-branch *'
  expect_output 'updated='
  has_line "$CASE_DIR/summary" 'Agent PR brought up to date with its base: none' ||
    fail "summary does not say none"
}

t_find_conflicts_behind_skips_draft() {
  behind_case draft
  expect_not_updated 11 draft
}

t_find_conflicts_behind_skips_auto_merge_off() {
  behind_case auto-merge-off
  expect_not_updated 12 'auto-merge is off'
}

t_find_conflicts_behind_skips_pr_held_by_agent_waiting() {
  behind_case held-waiting
  expect_stderr 'PR #13 skipped: behind its base but labelled agent-waiting, waiting on the owner'
  expect_no_call 'pr update-branch *'
  expect_output 'updated='
  has_line "$CASE_DIR/summary" 'Skipped, waiting on the owner: #13 (agent-waiting)' ||
    fail "skip not reported in the step summary"
}

t_find_conflicts_behind_skips_pr_held_by_ready_for_human() {
  behind_case held-human
  expect_stderr 'PR #14 skipped: behind its base but labelled ready-for-human, waiting on the owner'
  expect_no_call 'pr update-branch *'
  expect_output 'updated='
  has_line "$CASE_DIR/summary" 'Skipped, waiting on the owner: #14 (ready-for-human)' ||
    fail "skip not reported in the step summary"
}

t_find_conflicts_behind_skips_pr_without_agent_review() {
  behind_case no-review
  expect_not_updated 15 'no agent-review check'
}

t_find_conflicts_behind_skips_failed_agent_review() {
  behind_case failed-review
  expect_not_updated 16 'checks not green: agent-review'
}

# A superseded run leaves a CANCELLED run beside the newer one of the same
# check; only the latest counts.
t_find_conflicts_behind_ignores_stale_cancelled_run() {
  behind_case stale-cancelled
  expect_call 'pr update-branch 17 -R soodoh/example'
  expect_output 'updated=17'
  has_line "$CASE_DIR/summary" 'Agent PR brought up to date with its base: #17' ||
    fail "summary does not name #17"
}

# A queued re-run beside an older SUCCESS is not green, whatever startedAt the
# queued run reports (null, or the zero time).
t_find_conflicts_behind_queued_rerun_with_null_start_is_not_green() {
  behind_case queued-null
  expect_not_updated 18 'checks not green: agent-review'
}

t_find_conflicts_behind_queued_rerun_with_zero_start_is_not_green() {
  behind_case queued-epoch
  expect_not_updated 19 'checks not green: agent-review'
}

t_find_conflicts_behind_dry_run_names_the_pr_but_does_not_update() {
  behind_case dry-run DRY_RUN=1
  expect_no_call 'pr update-branch *'
  expect_output 'updated=20'
  expect_stderr '#20 is behind its base and ready: would update the branch'
  has_line "$CASE_DIR/summary" 'Agent PR brought up to date with its base: #20 (dry run)' ||
    fail "summary does not name #20 as a dry run"
}

t_find_conflicts_behind_failed_update_tries_the_next_candidate_only() {
  behind_case update-fails
  expect_stderr '::warning::could not update the branch of #21: GraphQL: merge conflict between base and head (updateBranch)'
  expect_call 'pr update-branch 21 -R soodoh/example'
  expect_call 'pr update-branch 22 -R soodoh/example'
  expect_no_call 'pr update-branch 23 *'
  expect_call_count 2 'pr update-branch *'
  expect_output 'updated=22'
}

t_find_conflicts_behind_with_no_behind_pr_updates_nothing() {
  behind_case none
  expect_no_call 'pr update-branch *'
  expect_output 'updated='
  expect_output 'conflicting='
  has_line "$CASE_DIR/summary" 'Agent PR brought up to date with its base: none' ||
    fail "summary does not say none"
}

## carry-review.sh publish (#192)

carry_from=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
carry_head=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
carry_env=(REPO=soodoh/example "HEAD_SHA=$carry_head" "FROM=$carry_from")

# expect_stdout_only_key_values: every stdout line is a key=value line, so
# stdout follows the scripts' key=value convention (README, Dry runs).
expect_stdout_only_key_values() {
  local bad
  bad="$(grep -vE '^[a-z_]+=' "$CASE_DIR/stdout" || true)"
  [[ -z "$bad" ]] || fail "stdout has lines that are not key=value: $(tr '\n' '|' <<<"$bad")"
}

# expect_not_carried REASON: no check run was posted and the run says carry=false with REASON.
expect_not_carried() {
  expect_status 0
  expect_output 'carry=false'
  expect_output "reason=$1"
  expect_no_call 'api -X POST *'
  expect_stdout_only_key_values
}

t_carry_publish_posts_the_carried_check_run() {
  fixtures carry-publish-success carry-publish-post
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_status 0
  expect_output 'carry=true'
  expect_output "reason=agent-review carried over from $carry_from"
  expect_call_count 1 'api -X POST *'
  expect_call_count 1 'api -X POST repos/soodoh/example/check-runs *'
  expect_call "api -X POST repos/soodoh/example/check-runs --input - <<< {\\n  \"name\": \"agent-review\",\\n  \"head_sha\": \"$carry_head\",\\n  \"status\": \"completed\",\\n  \"conclusion\": \"success\",\\n  \"output\": {\\n    \"title\": \"Carried over from aaaaaaaaaaaa\",\\n    \"summary\": \"This commit only merges the base branch into $carry_from, which passed agent review, and the PR's own diff is unchanged, so the review was not run again.\"\\n  }\\n}"
  has_line "$CASE_DIR/summary" "agent-review carried over from $carry_from to $carry_head: *" ||
    fail "carry not reported in the step summary"
}

# gh prints the new check run's URL; it must not reach stdout, which holds only
# key=value lines (README, Dry runs).
t_carry_publish_stdout_holds_only_key_value_lines() {
  fixtures carry-publish-success carry-publish-post
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_status 0
  expect_output 'carry=true'
  expect_stdout_only_key_values
}

t_carry_publish_does_not_carry_a_failed_review() {
  fixtures carry-publish-failure
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_not_carried "the latest agent-review from soodoh-agent on $carry_from is failure, not success"
}

t_carry_publish_does_not_carry_a_cancelled_review() {
  fixtures carry-publish-cancelled
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_not_carried "the latest agent-review from soodoh-agent on $carry_from is cancelled, not success"
}

t_carry_publish_ignores_a_review_from_another_app() {
  fixtures carry-publish-other-app
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_not_carried "the latest agent-review from soodoh-agent on $carry_from is none, not success"
}

t_carry_publish_does_not_carry_when_there_is_no_review() {
  fixtures carry-publish-absent
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_not_carried "the latest agent-review from soodoh-agent on $carry_from is none, not success"
}

t_carry_publish_read_failure_means_no_carry() {
  fixtures carry-publish-read-fails
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_not_carried "an error occurred in publish"
}

t_carry_publish_post_failure_means_no_carry() {
  fixtures carry-publish-success carry-publish-post-fails
  script_args=(publish)
  run scripts/carry-review.sh "${carry_env[@]}"
  expect_status 0
  expect_output 'carry=false'
  expect_output 'reason=an error occurred in publish'
  expect_call_count 1 'api -X POST *'
  expect_stdout_only_key_values
}

## find-conflicts.sh: update-branch refused over workflow changes (#107)

# The unblock token has no `workflows` permission, so GitHub refuses to merge in
# a base that changed workflow files. The PR goes to fix for a rebase instead of
# staying BEHIND. PR 7 is the refused one; PR 8 would update fine.
t_find_conflicts_refused_update_goes_to_fix() {
  fixtures find-conflicts-behind-refused find-conflicts-behind find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '::warning::could not update the branch of #7: GraphQL: refusing to allow a GitHub App to create or update workflow *'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=conflict'
  # shellcheck disable=SC2016 # backticks are markdown in the comment, not command substitution
  expect_call 'pr comment 7 -R soodoh/example --body <!-- agent:conflict-fix --> abc7 base=fff9999 kind=workflow\nThis PR is behind its base, and the base changed workflow files, which the Agent App can'\''t merge in (GitHub refused `gh pr update-branch`). Dispatched a rebase, attempt 1 of 2.'
  expect_no_call 'pr update-branch 8 *'
  expect_no_call 'pr edit *'
  has_line "$CASE_DIR/summary" "Agent PR sent to fix for a rebase (the base changed workflow files the App can't merge in): #7" ||
    fail "the PR sent to fix is not named in the step summary"
  has_line "$CASE_DIR/summary" 'Agent PR brought up to date with its base: none' ||
    fail "the update line should say none"
}

# A fix agent never runs on a branch with no issue number (the fix gate refuses
# it), so a refusal there goes to the owner (#228): ready-for-human only, since
# no agent-waiting reply can resume it, auto-merge off, and a comment naming
# the refusal with the head SHA and the marker. No fix, no conflict-fix marker,
# and it is not the run's update: PR 8 is tried next.
t_find_conflicts_refused_update_on_a_non_issue_branch_goes_to_the_owner() {
  fixtures find-conflicts-behind-refused-non-issue find-conflicts-behind find-conflicts-write review-result
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '*agent/skills-sync is not an agent/<issue-number>-<slug> branch, so no fix agent runs on it; handing it to the owner'
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human'
  expect_no_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  # shellcheck disable=SC2016 # backticks are markdown in the comment, not command substitution
  expect_call 'pr comment 7 -R soodoh/example --body @soodoh GitHub refused to bring this PR up to date with its base at abc7 (`gh pr update-branch` failed with a workflow-permission error): the base changed workflow files, which the Agent App can'\''t merge in. No fix agent runs on `agent/skills-sync`, since it isn'\''t an `agent/<issue-number>-<slug>` branch, so update or rebase it by hand. <!-- agent:update-refused -->'
  expect_call_count 1 'pr comment *'
  expect_no_call 'workflow run *'
  expect_no_call 'issue edit *'
  expect_call 'pr update-branch 8 -R soodoh/example'
  has_line "$CASE_DIR/summary" "Handed to the owner (the base changed workflow files the App can't merge in, and no fix agent runs on the branch): #7" ||
    fail "the escalated PR is not named in the step summary"
  has_line "$CASE_DIR/summary" 'Agent PR brought up to date with its base: #8' ||
    fail "PR 8 should be the update"
}

# The same head was already handed to the owner (who then removed the label):
# no second escalation, and PR 8 is tried.
t_find_conflicts_refused_update_on_a_non_issue_branch_escalates_once_per_head() {
  fixtures find-conflicts-behind-refused-non-issue-escalated find-conflicts-behind-refused-non-issue find-conflicts-behind find-conflicts-write review-result
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '#7: GitHub refused the update because the base changed workflow files; already handed to the owner at abc7'
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
  expect_no_call 'pr merge *'
  expect_no_call 'workflow run *'
  expect_call 'pr update-branch 8 -R soodoh/example'
}

# Any other update failure on a non-issue branch only warns, as on any branch.
t_find_conflicts_unrelated_update_failure_on_a_non_issue_branch_warns_and_tries_next() {
  fixtures find-conflicts-behind-failed find-conflicts-behind-refused-non-issue find-conflicts-behind find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '::warning::could not update the branch of #7: GraphQL: Merge conflict between base and head (updatePullRequestBranch)'
  expect_call 'pr update-branch 8 -R soodoh/example'
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
  expect_no_call 'workflow run *'
  expect_no_call 'api *'
}

t_find_conflicts_refused_update_with_marker_dispatches_nothing_and_tries_next() {
  fixtures find-conflicts-behind-marked find-conflicts-behind find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '#7: a conflict fix was already dispatched for abc7'
  expect_no_call 'workflow run *'
  expect_no_call 'pr comment *'
  expect_call 'pr update-branch 8 -R soodoh/example'
  has_line "$CASE_DIR/summary" 'Agent PR brought up to date with its base: #8' ||
    fail "PR 8 should be the update"
}

# Two earlier rebases that didn't land (the head neither contains one base nor
# is the one that was marked) use the budget up. The refusal here is the REST
# wording, with the HTTP status.
t_find_conflicts_refused_update_escalates_after_unresolved_attempts() {
  fixtures find-conflicts-behind-attempts find-conflicts-behind find-conflicts-write review-result
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call "pr comment 7 -R soodoh/example --body @soodoh this PR is behind its base, which changed workflow files the Agent App can't merge in (GitHub refused \`gh pr update-branch\` with a workflow-permission error), and 2 rebase attempts didn't bring it up to date."
  expect_no_call 'workflow run *'
  expect_call 'pr update-branch 8 -R soodoh/example'
}

t_find_conflicts_unrelated_update_failure_warns_and_tries_next() {
  fixtures find-conflicts-behind-failed find-conflicts-behind find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '::warning::could not update the branch of #7: GraphQL: Merge conflict between base and head (updatePullRequestBranch)'
  expect_call 'pr update-branch 8 -R soodoh/example'
  expect_no_call 'workflow run *'
  expect_no_call 'pr comment *'
  expect_no_call 'pr edit *'
  expect_no_call 'api *'
}

t_find_conflicts_refused_update_dry_run_writes_nothing() {
  fixtures find-conflicts-behind-refused find-conflicts-behind find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}" DRY_RUN=1
  expect_status 0
  expect_stderr '#7 is behind its base and ready: would update the branch'
  expect_no_call 'pr update-branch *'
  expect_no_call 'pr comment *'
  expect_no_call 'pr edit *'
  expect_no_call 'workflow run *'
}

## find-conflicts.sh: a plain conflict-fix marker for the head (#233)
#
# A plain marker is a fix for a conflict, which ends without a session once the
# PR is MERGEABLE, so it never brings a BEHIND PR up to date. Only a
# kind=workflow marker stops the workflow hand-off; the plain one still counts
# against MAX_ATTEMPTS.

t_find_conflicts_refused_update_with_a_plain_marker_goes_to_fix() {
  fixtures find-conflicts-behind-plain-marked find-conflicts-behind-refused find-conflicts-behind find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_no_stderr '*already dispatched*'
  expect_call 'api repos/soodoh/example/compare/aaa1111...abc7 --jq .status'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=conflict'
  # shellcheck disable=SC2016 # backticks are markdown in the comment, not command substitution
  expect_call 'pr comment 7 -R soodoh/example --body <!-- agent:conflict-fix --> abc7 base=fff9999 kind=workflow\nThis PR is behind its base, and the base changed workflow files, which the Agent App can'\''t merge in (GitHub refused `gh pr update-branch`). Dispatched a rebase, attempt 2 of 2.'
  expect_no_call 'pr update-branch 8 *'
  has_line "$CASE_DIR/summary" "Agent PR sent to fix for a rebase (the base changed workflow files the App can't merge in): #7" ||
    fail "the PR sent to fix is not named in the step summary"
}

t_find_conflicts_refused_update_with_a_plain_marker_escalates_when_attempts_are_spent() {
  fixtures find-conflicts-behind-plain-marked-spent find-conflicts-behind-refused find-conflicts-behind find-conflicts-write review-result
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
  expect_call "pr comment 7 -R soodoh/example --body @soodoh this PR is behind its base, which changed workflow files the Agent App can't merge in (GitHub refused \`gh pr update-branch\` with a workflow-permission error), and 2 rebase attempts didn't bring it up to date."
  expect_no_call 'workflow run *'
  expect_call 'pr update-branch 8 -R soodoh/example'
}

# The conflict path is unchanged: a marker of any kind for the head, here a
# kind=workflow one, means a fix was already dispatched.
t_find_conflicts_conflict_with_a_workflow_marker_dispatches_nothing() {
  fixtures find-conflicts-workflow-marked find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_stderr '#7: a conflict fix was already dispatched for abc123'
  expect_no_call 'workflow run *'
  expect_no_call 'pr comment *'
  expect_output 'conflicting='
}

## find-conflicts.sh mergeability reads (#195)

# sleep_stub: a `sleep` first on PATH that records its argument in
# $CASE_DIR/sleeps instead of waiting.
sleep_stub() {
  # shellcheck disable=SC2016 # $1 belongs to the stub, not to this shell
  printf '#!/bin/sh\necho "$1" >>"%s/sleeps"\n' "$CASE_DIR" >"$CASE_DIR/bin/sleep"
  chmod +x "$CASE_DIR/bin/sleep"
  : >"$CASE_DIR/sleeps"
}

# A CONFLICTING read is settled whatever the merge state reads: one read, then
# the conflict fix.
t_find_conflicts_conflicting_read_with_unknown_merge_state_is_settled() {
  sleep_stub
  fixtures find-conflicts-conflicting-unknown find-conflicts-write
  run scripts/find-conflicts.sh "${conflict_env[@]}" MERGEABLE_TRIES=3
  expect_status 0
  expect_call_count 1 'pr view 7 *'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=conflict'
  expect_output 'conflicting=7'
  [[ ! -s "$CASE_DIR/sleeps" ]] || fail "slept: $(tr '\n' ' ' <"$CASE_DIR/sleeps")"
}

# The wait is one budget for the whole sweep: every PR is read once, then only
# the unsettled ones (7 and 8 UNKNOWN, 9 MERGEABLE with an UNKNOWN merge state)
# again, MERGEABLE_TRIES reads each and MERGEABLE_TRIES - 1 waits in all, not
# per PR. The settled PR 10 is read once. Each PR left over is logged with both
# fields.
t_find_conflicts_unknown_reads_share_one_wait_budget() {
  sleep_stub
  fixtures find-conflicts-unknown
  run scripts/find-conflicts.sh REPO=soodoh/example MERGEABLE_TRIES=3 MERGEABLE_WAIT=4
  expect_status 0
  expect_call_count 3 'pr view 7 *'
  expect_call_count 3 'pr view 8 *'
  expect_call_count 3 'pr view 9 *'
  expect_call_count 1 'pr view 10 *'
  [[ "$(tr '\n' ' ' <"$CASE_DIR/sleeps")" == "4 4 " ]] ||
    fail "expected two 4s waits in all, got: $(tr '\n' ' ' <"$CASE_DIR/sleeps")"
  expect_stderr '#7: mergeability UNKNOWN, merge state UNKNOWN; left for the next run'
  expect_stderr '#8: mergeability UNKNOWN, merge state UNKNOWN; left for the next run'
  expect_stderr '#9: mergeability MERGEABLE, merge state UNKNOWN; left for the next run'
  expect_no_stderr '#10: *'
  expect_no_call 'pr update-branch *'
  expect_output 'conflicting='
}

# A carry check that ended green (review.yml's carry jobs no longer fail on a
# failed step) doesn't hold the PR back.
t_find_conflicts_behind_updates_a_pr_with_green_carry_checks() {
  fixtures find-conflicts-behind-carry
  run scripts/find-conflicts.sh REPO=soodoh/example
  expect_status 0
  expect_call 'pr update-branch 25 -R soodoh/example'
  expect_output 'updated=25'
}

## check-conflict.sh and conflict-fix-result.sh with a behind PR (#107)
#
# Only a PR the unblock sweep sent to fix over a workflow-permission refusal
# (its marker for the head carries kind=workflow) is mergeable-but-behind work.
# It is behind when `compare/<base>...<head>` says behind_by > 0, whatever its
# merge state (BLOCKED, UNSTABLE and DRAFT hide it). Any other conflict fix
# keeps the old rule: MERGEABLE means nothing to do. When the marker comments
# can't be read, the comparison alone decides.

t_check_conflict_runs_the_session_for_a_handed_off_pr_that_is_behind() {
  fixtures check-conflict-pr handoff-marker compare-behind
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=BEHIND'
}

t_check_conflict_skips_a_handed_off_pr_that_is_up_to_date() {
  fixtures check-conflict-pr handoff-marker compare-up-to-date
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=MERGEABLE'
}

t_check_conflict_skips_a_behind_pr_that_was_not_handed_off() {
  fixtures check-conflict-pr handoff-no-marker compare-behind
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=MERGEABLE'
}

t_check_conflict_runs_the_session_when_the_marker_comments_cannot_be_read() {
  fixtures check-conflict-pr handoff-comments-error compare-behind
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=BEHIND'
}

t_check_conflict_skips_an_up_to_date_pr_when_the_marker_comments_cannot_be_read() {
  fixtures check-conflict-pr handoff-comments-error compare-up-to-date
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=MERGEABLE'
}

t_check_conflict_runs_the_session_when_neither_the_marker_comments_nor_the_comparison_can_be_read() {
  fixtures check-conflict-pr handoff-comments-error compare-error
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=BEHIND'
}

t_check_conflict_runs_the_session_for_a_handed_off_pr_when_the_comparison_fails() {
  fixtures check-conflict-pr handoff-marker compare-error
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=BEHIND'
}

t_check_conflict_runs_the_session_for_a_handed_off_pr_when_the_comparison_is_unreadable() {
  fixtures check-conflict-pr handoff-marker compare-garbled
  run scripts/check-conflict.sh REPO=soodoh/example NUMBER=7
  expect_status 0
  expect_output 'mergeable=BEHIND'
}

t_conflict_fix_result_escalates_a_handed_off_behind_pr_whose_head_did_not_move() {
  fixtures conflict-fix-result-pr handoff-marker compare-behind review-result
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 RUN_URL=https://example.test/run/1 OUTCOME=success
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
}

t_conflict_fix_result_escalates_a_handed_off_pr_when_the_comparison_fails() {
  fixtures conflict-fix-result-pr handoff-marker compare-error review-result
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 RUN_URL=https://example.test/run/1 OUTCOME=success
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
}

t_conflict_fix_result_escalates_a_behind_pr_when_the_marker_comments_cannot_be_read() {
  fixtures conflict-fix-result-pr handoff-comments-error compare-behind review-result
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 RUN_URL=https://example.test/run/1 OUTCOME=success
  expect_status 0
  expect_call 'pr edit 7 -R soodoh/example --add-label ready-for-human,agent-waiting'
}

t_conflict_fix_result_leaves_an_up_to_date_pr_alone_when_the_marker_comments_cannot_be_read() {
  fixtures conflict-fix-result-pr handoff-comments-error compare-up-to-date review-result
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 RUN_URL=https://example.test/run/1 OUTCOME=success
  expect_status 0
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
}

t_conflict_fix_result_leaves_a_handed_off_pr_alone_when_it_is_up_to_date() {
  fixtures conflict-fix-result-pr handoff-marker compare-up-to-date review-result
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 RUN_URL=https://example.test/run/1 OUTCOME=success
  expect_status 0
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
}

t_conflict_fix_result_leaves_a_behind_pr_alone_when_the_session_was_skipped() {
  fixtures conflict-fix-result-pr handoff-marker compare-behind review-result
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 RUN_URL=https://example.test/run/1 OUTCOME=skipped
  expect_status 0
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
}

t_conflict_fix_result_leaves_a_behind_pr_alone_when_it_was_not_handed_off() {
  fixtures conflict-fix-result-pr handoff-no-marker compare-behind review-result
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 RUN_URL=https://example.test/run/1 OUTCOME=success
  expect_status 0
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
}

t_conflict_fix_result_fails_when_the_pr_cannot_be_read() {
  fixtures pr-view-error
  run scripts/conflict-fix-result.sh REPO=soodoh/example PR=7 HEAD_SHA=abc123 OUTCOME=success RUN_URL=https://example.test/run/1 MERGEABLE_TRIES=1 MERGEABLE_WAIT=0
  expect_status 1
  expect_stderr '*could not read PR #7*'
  expect_no_call 'pr edit *'
  expect_no_call 'pr comment *'
}

## carry-review.sh compare (#260)

# carry_git ARG...: git in the case's scratch repo, with a fixed identity and
# none of the user's config.
carry_git() {
  HOME="$CASE_DIR" GIT_CONFIG_NOSYSTEM=1 git -C "$CASE_DIR/repo" \
    -c user.name=test -c user.email=test@example.com -c commit.gpgsign=false "$@"
}

# carry_set_line FILE N TEXT: replace line N of FILE (in the scratch repo).
carry_set_line() {
  awk -v n="$2" -v t="$3" 'NR == n { $0 = t } { print }' "$CASE_DIR/repo/$1" >"$CASE_DIR/line.tmp" &&
    mv "$CASE_DIR/line.tmp" "$CASE_DIR/repo/$1"
}

# carry_setup BASE_LINE: a scratch repo whose main has f.txt (40 lines),
# bin.dat (binary) and run.sh. Branch pr edits line 20 of f.txt, changes
# bin.dat and makes run.sh executable; its tip is $carry_prev. main then edits
# line BASE_LINE of f.txt. pr is left checked out, with main not merged yet.
carry_setup() {
  mkdir "$CASE_DIR/repo"
  carry_git init -q
  carry_git checkout -q -b main
  seq 1 40 | sed 's/^/line /' >"$CASE_DIR/repo/f.txt"
  carry_bin one
  printf 'echo hi\n' >"$CASE_DIR/repo/run.sh"
  chmod 644 "$CASE_DIR/repo/run.sh"
  carry_git add -A
  carry_git commit -q -m base
  carry_git checkout -q -b pr
  carry_set_line f.txt 20 'pr line 20'
  carry_bin two
  chmod 755 "$CASE_DIR/repo/run.sh"
  carry_git commit -q -am pr
  carry_prev="$(carry_git rev-parse HEAD)"
  carry_git checkout -q main
  carry_set_line f.txt "$1" "main line $1"
  carry_git commit -q -am main
  carry_git checkout -q pr
}

# carry_compare HEAD: run compare on HEAD in the scratch repo, with
# origin/main at main's tip.
carry_compare() {
  carry_git update-ref refs/remotes/origin/main main
  script_args=(compare)
  cd "$CASE_DIR/repo" || return
  run scripts/carry-review.sh "HEAD_SHA=$1" BASE_REF=main
  cd "$ROOT" || return
}

# carry_merge_head: merge main into pr and print the merge commit.
carry_merge_head() {
  carry_git merge -q --no-edit main >/dev/null
  carry_git rev-parse HEAD
}

# carry_bin TEXT: write bin.dat (binary: it holds NUL bytes) ending in TEXT.
carry_bin() { printf 'bin\000ary\000%s' "$1" >"$CASE_DIR/repo/bin.dat"; }

# carry_evil_merge_head CMD [ARG...]: merge main into pr, run CMD to change the
# tree before the merge commit, and print the commit.
carry_evil_merge_head() {
  carry_git merge -q --no-commit --no-ff main >/dev/null 2>&1
  "$@"
  carry_git add -A
  carry_git commit -q --no-edit
  carry_git rev-parse HEAD
}

t_carry_compare_carries_a_base_edit_far_from_the_pr_hunk() {
  carry_setup 2
  head="$(carry_merge_head)"
  carry_compare "$head"
  expect_status 0
  expect_output 'carry=true'
  expect_output "from=$carry_prev"
  expect_stdout_only_key_values
}

t_carry_compare_reviews_a_base_edit_within_the_hunk_context() {
  carry_setup 17
  head="$(carry_merge_head)"
  carry_compare "$head"
  expect_status 0
  expect_output 'carry=false'
  expect_output "reason=the PR's own diff changed between $carry_prev and $head"
}

t_carry_compare_reviews_an_edit_made_in_the_merge_commit() {
  carry_setup 2
  head="$(carry_evil_merge_head carry_set_line f.txt 35 'merge line 35')"
  carry_compare "$head"
  expect_output 'carry=false'
  expect_output "reason=the PR's own diff changed between $carry_prev and $head"
}

t_carry_compare_reviews_a_whitespace_change_to_a_pr_line() {
  carry_setup 2
  head="$(carry_evil_merge_head carry_set_line f.txt 20 'pr line 20 ')"
  carry_compare "$head"
  expect_output 'carry=false'
  expect_output "reason=the PR's own diff changed between $carry_prev and $head"
}

t_carry_compare_reviews_a_merge_that_changes_the_pr_binary() {
  carry_setup 2
  head="$(carry_evil_merge_head carry_bin three)"
  carry_compare "$head"
  expect_output 'carry=false'
  expect_output "reason=the PR's own diff changed between $carry_prev and $head"
}

t_carry_compare_reviews_a_merge_that_changes_the_pr_mode() {
  carry_setup 2
  head="$(carry_evil_merge_head chmod 644 "$CASE_DIR/repo/run.sh")"
  carry_compare "$head"
  expect_output 'carry=false'
  expect_output "reason=the PR's own diff changed between $carry_prev and $head"
}

t_carry_compare_reviews_a_head_that_is_not_a_merge() {
  carry_setup 2
  carry_compare "$carry_prev"
  expect_output 'carry=false'
  expect_output "reason=$carry_prev is not a merge commit with exactly two parents"
}

t_carry_compare_reviews_an_octopus_merge() {
  carry_setup 2
  carry_git checkout -q -b side main~1
  printf 'side\n' >"$CASE_DIR/repo/side.txt"
  carry_git add side.txt
  carry_git commit -q -m side
  carry_git checkout -q pr
  carry_git merge -q --no-edit main side >/dev/null
  head="$(carry_git rev-parse HEAD)"
  carry_compare "$head"
  expect_output 'carry=false'
  expect_output "reason=$head is not a merge commit with exactly two parents"
}

t_carry_compare_reviews_a_second_parent_not_on_the_base() {
  carry_setup 2
  carry_git checkout -q -b side main
  printf 'side\n' >"$CASE_DIR/repo/side.txt"
  carry_git add side.txt
  carry_git commit -q -m side
  side="$(carry_git rev-parse HEAD)"
  carry_git checkout -q pr
  carry_git merge -q --no-edit side >/dev/null
  head="$(carry_git rev-parse HEAD)"
  carry_compare "$head"
  expect_output 'carry=false'
  expect_output "reason=the second parent $side is not on origin/main"
}

## collect-retro.sh failed-run list (#219)

retro_env=(REPO=soodoh/example SINCE=2026-12-03T09:00:00Z WORKFLOW=agents.yml)

# One query per conclusion, filtered by the server: a run at the window's
# first moment (the kind a capped, newest-first list dropped) is listed, and
# the conclusions are merged newest first.
t_collect_retro_lists_failed_runs_per_conclusion() {
  fixtures collect-retro-failed-runs
  run scripts/collect-retro.sh "${retro_env[@]}" "OUT=$CASE_DIR/out.md"
  expect_status 0
  for c in failure cancelled timed_out startup_failure; do
    expect_call_count 1 "api --paginate repos/soodoh/example/actions/workflows/agents.yml/runs?created=%3E%3D2026-12-03&status=$c&per_page=100 --jq *"
  done
  expect_no_call 'run list *'
  sed -n '/^## Failed or cancelled runs of agents.yml$/,$p' "$CASE_DIR/out.md" >"$CASE_DIR/section"
  printf '%s\n' '## Failed or cancelled runs of agents.yml' '' \
    '- 2026-12-09T12:00:00Z workflow_dispatch failure: implement #12 https://github.com/soodoh/example/actions/runs/5' \
    '- 2026-12-08T17:45:10Z pull_request_target startup_failure: feat: another thing https://github.com/soodoh/example/actions/runs/4' \
    '- 2026-12-06T08:30:00Z pull_request_target cancelled: fix: a thing https://github.com/soodoh/example/actions/runs/3' \
    '- 2026-12-03T00:00:05Z issues failure: triage #9 https://github.com/soodoh/example/actions/runs/1' >"$CASE_DIR/want"
  diff -u "$CASE_DIR/want" "$CASE_DIR/section" >"$CASE_DIR/diff" ||
    fail "failed-run section differs: $(tr '\n' '|' <"$CASE_DIR/diff")"
}

t_collect_retro_fails_when_a_run_query_fails() {
  fixtures collect-retro-runs-unreadable collect-retro-failed-runs
  run scripts/collect-retro.sh "${retro_env[@]}" "OUT=$CASE_DIR/out.md"
  [[ "$status" != 0 ]] || fail "exit status 0, expected a failure"
}

## session-summary.sh permission denials (#254)

# summary_exec DENIALS: write an execution file (a JSON array of SDK messages)
# whose result message has permission_denials DENIALS (JSON), and run the
# script on it.
summary_exec() {
  cat >"$CASE_DIR/exec.json" <<EOF
[{"type": "system", "subtype": "init"},
 {"type": "assistant", "message": {"content": []}},
 {"type": "result", "subtype": "success", "num_turns": 4, "total_cost_usd": 0.25,
  "result": "All done.", "permission_denials": $1}]
EOF
  run scripts/session-summary.sh "EXECUTION_FILE=$CASE_DIR/exec.json"
}

summary_no_denials="## Agent session

Outcome: success, turns: 4, cost: \$0.25

### Final message

All done."

t_session_summary_lists_a_bash_denial_on_one_line() {
  local long
  long="$(printf 'x%.0s' $(seq 1 250))"
  summary_exec "[{\"tool_name\": \"Bash\", \"tool_use_id\": \"t1\", \"tool_input\": {\"command\": \"git commit -m one\\ntwo $long\", \"description\": \"commit\"}}]"
  expect_status 0
  want="- Bash: git commit -m one two $(printf 'x%.0s' $(seq 1 178))..."
  printf '%s\n' '## Agent session' '' "Outcome: success, turns: 4, cost: \$0.25" '' '### Permission denials' '' \
    "$want" '' '### Final message' '' 'All done.' '' >"$CASE_DIR/want"
  diff -u "$CASE_DIR/want" "$CASE_DIR/stdout" >"$CASE_DIR/diff" || fail "stdout differs: $(tr '\n' '|' <"$CASE_DIR/diff")"
  diff -u "$CASE_DIR/want" "$CASE_DIR/summary" >"$CASE_DIR/diff" ||
    fail "step summary differs: $(tr '\n' '|' <"$CASE_DIR/diff")"
}

t_session_summary_lists_other_tools_as_compact_json() {
  summary_exec '[{"tool_name": "Edit", "tool_use_id": "t2", "tool_input": {"file_path": "/a/b", "old_string": "x"}},
    "not an object", {"tool_use_id": "t3"}]'
  expect_status 0
  expect_output '### Permission denials'
  expect_output '- Edit: {"file_path":"/a/b","old_string":"x"}'
  expect_output '- ?: ?'
  [[ "$(grep -c '^- ?: ?$' "$CASE_DIR/stdout")" == 2 ]] || fail "expected two placeholder lines"
}

t_session_summary_without_denials_is_unchanged() {
  # The output from before #254, byte for byte (it ends in a blank line).
  printf '%s\n\n' "$summary_no_denials" >"$CASE_DIR/want"
  for denials in '[]' 'null' '{}'; do
    summary_exec "$denials"
    expect_status 0
    cmp -s "$CASE_DIR/want" "$CASE_DIR/stdout" ||
      fail "output with permission_denials $denials: $(tr '\n' '|' <"$CASE_DIR/stdout")"
  done
}

## dev/check-prompt-paths.sh

# prompt_paths LINE...: run the check on fixture prompt text, one line per
# argument, written to $CASE_DIR/p.md, with the real allowlist.
prompt_paths() {
  printf '%s\n' "$@" >"$CASE_DIR/p.md"
  run dev/check-prompt-paths.sh FILES="$CASE_DIR/p.md"
}

# expect_violations N: stdout holds exactly N violation lines.
expect_violations() {
  [[ "$(wc -l <"$CASE_DIR/stdout")" -eq "$1" ]] || fail "expected $1 violation lines, got: $(tr '\n' '|' <"$CASE_DIR/stdout")"
}

t_prompt_paths_pass_on_main_prompts() {
  run dev/check-prompt-paths.sh
  expect_status 0
  expect_violations 0
}

# With nothing allowed, the real tree's known mentions are reported, so the case
# above can't pass by scanning nothing (for example if yq returned no prompts).
t_prompt_paths_scan_real_prompts() {
  : >"$CASE_DIR/empty.txt"
  run dev/check-prompt-paths.sh ALLOWLIST="$CASE_DIR/empty.txt"
  expect_status 1
  expect_output '.github/workflows/triage.yml: docs/agents/issue-tracker.md'
  expect_output '.github/workflows/to-tickets.yml: docs/agents/issue-tracker.md'
  expect_output '.github/workflows/retro.yml: CODING_STANDARDS.md'
}

t_prompt_paths_missing_allowlist_is_an_error() {
  printf 'See GLOSSARY.md.\n' >"$CASE_DIR/p.md"
  run dev/check-prompt-paths.sh ALLOWLIST="$CASE_DIR/nope.txt" FILES="$CASE_DIR/p.md"
  expect_status 2
  expect_stderr '*allowlist*missing*'
}

t_prompt_paths_flag_path_not_in_allowlist() {
  prompt_paths 'Read docs/agents/workflow.md before you start.'
  expect_status 1
  expect_output "$CASE_DIR/p.md: docs/agents/workflow.md"
  expect_violations 1
}

t_prompt_paths_read_yaml_prompt_blocks() {
  cat >"$CASE_DIR/w.yml" <<'YAML'
on: workflow_call
jobs:
  call:
    uses: ./.github/workflows/other.yml
  agent:
    runs-on: ubuntu-latest
    steps:
      - run: echo docs/agents/ignored.md
      - with:
          prompt: |
            Follow docs/agents/issue-tracker.md.
            Then read docs/agents/workflow.md.
YAML
  run dev/check-prompt-paths.sh FILES="$CASE_DIR/w.yml"
  expect_status 1
  expect_output "$CASE_DIR/w.yml: docs/agents/workflow.md"
  expect_violations 1
}

t_prompt_paths_accept_root_files_flag_other_docs_agents() {
  prompt_paths 'See GLOSSARY.md and CODING_STANDARDS.md.' 'Also see docs/agents/other.md.'
  expect_status 1
  expect_output "$CASE_DIR/p.md: docs/agents/other.md"
  expect_violations 1
}

t_prompt_paths_flag_root_file_missing_from_allowlist() {
  printf 'docs/agents/domain.md\n' >"$CASE_DIR/allow.txt"
  printf 'See GLOSSARY.md.\n' >"$CASE_DIR/p.md"
  run dev/check-prompt-paths.sh ALLOWLIST="$CASE_DIR/allow.txt" FILES="$CASE_DIR/p.md"
  expect_status 1
  expect_output "$CASE_DIR/p.md: GLOSSARY.md"
}

t_prompt_paths_accept_allowlisted_and_bare_directory() {
  prompt_paths 'Follow docs/agents/issue-tracker.md and CODING_STANDARDS.md.' \
    'Steering files: AGENTS.md, docs/agents/, .claude/.'
  expect_status 0
  expect_violations 0
}

t_prompt_paths_exempt_sentence_naming_automation_repo() {
  prompt_paths 'This is the rule in the Verification section of docs/agents/workflow.md in soodoh/agent-workflows.'
  expect_status 0
}

t_prompt_paths_second_sentence_does_not_exempt() {
  prompt_paths 'Read docs/agents/workflow.md. The source is soodoh/agent-workflows.'
  expect_status 1
  expect_output "$CASE_DIR/p.md: docs/agents/workflow.md"
}

t_prompt_paths_exemption_covers_only_its_sentence() {
  prompt_paths 'Read docs/agents/workflow.md in soodoh/agent-workflows. Then read docs/agents/other.md.'
  expect_status 1
  expect_output "$CASE_DIR/p.md: docs/agents/other.md"
  expect_violations 1
}

## scripts/report-setup-failure.sh (#139)

setup_env=(REPO=soodoh/example NUMBER=7 RUN_URL=https://example.test/run/2)

t_setup_failure_implement_comments_on_the_first_failure() {
  fixtures setup-failure-fresh setup-failure-write
  run scripts/report-setup-failure.sh "${setup_env[@]}" KIND=implement
  expect_status 0
  expect_call_count 1 'issue comment 7 -R soodoh/example --body @soodoh agent setup failed before the session started, so no code was written: https://example.test/run/2. *\n<!-- agent:setup-failure -->'
  expect_no_call 'pr comment *'
}

t_setup_failure_fix_names_the_redispatch() {
  fixtures setup-failure-fresh setup-failure-write
  run scripts/report-setup-failure.sh "${setup_env[@]}" KIND=fix REASON=review
  expect_status 0
  expect_call_count 1 'pr comment 7 -R soodoh/example --body @soodoh agent setup failed before the fix session started, so nothing was pushed: https://example.test/run/2. *gh workflow run agents.yml --ref main -f task=fix -f number=7 -f reason=review*\n<!-- agent:setup-failure -->'
  expect_no_call 'issue comment *'
}

# The latest agent comment is already a setup-failure comment: a human's
# comment, or a person quoting the marker, doesn't end the streak.
t_setup_failure_stays_quiet_during_a_streak() {
  fixtures setup-failure-streak setup-failure-write
  run scripts/report-setup-failure.sh "${setup_env[@]}" KIND=implement
  expect_status 0
  expect_stderr '::notice::#7 already has an unanswered setup-failure comment; not pinging again'
  expect_no_call 'issue comment *'
  expect_no_call 'pr comment *'
}

# A later agent comment (the run notes of a run that got through setup) ends the streak.
t_setup_failure_pings_again_after_the_streak_resets() {
  fixtures setup-failure-reset setup-failure-write
  run scripts/report-setup-failure.sh "${setup_env[@]}" KIND=fix REASON=ci
  expect_status 0
  expect_call_count 1 'pr comment 7 -R soodoh/example --body @soodoh agent setup failed before the fix session started*'
}

t_setup_failure_comments_when_the_comments_cannot_be_read() {
  fixtures setup-failure-unreadable setup-failure-write
  run scripts/report-setup-failure.sh "${setup_env[@]}" KIND=implement
  expect_status 0
  expect_stderr '::warning::could not read the comments on #7; posting the setup-failure comment anyway'
  expect_call_count 1 'issue comment 7 -R soodoh/example --body @soodoh agent setup failed*'
}

# review-result.sh: a PR the owner holds gets the comment and the check run,
# but no fix dispatch, label, issue edit or @-ping. A verdict that would escalate
# on an unheld PR still turns auto-merge off, so a passing check can't merge a
# PR the owner hasn't answered.
# held_review_case VERDICT FIXTURE...: run the review with VERDICT on a PR held
# through the first fixture dir (which has the label), with the other dirs and
# review-result after it, and check what a held PR never gets.
held_review_case() {
  local verdict="$1"
  shift
  fixtures "$@" review-result
  printf 'Finding.\n' >"$CASE_DIR/body.md"
  run scripts/review-result.sh "${review_env[@]}" VERDICT="$verdict" BODY_FILE="$CASE_DIR/body.md" \
    AGENT_DISPATCH_WORKFLOW=agents.yml ${held_env[@]+"${held_env[@]}"}
  expect_status 0
  expect_call 'pr comment 7 -R soodoh/example --body-file *'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *'
  expect_no_call 'workflow run *'
  expect_no_call 'pr edit *'
  expect_no_call 'issue edit *'
  expect_no_call 'pr comment 7 -R soodoh/example --body *'
  expect_no_call 'api graphql *'
}
held_env=()

# expect_held_auto_merge_off VERDICT LABEL: the held PR's auto-merge was read and turned off.
expect_held_auto_merge_off() {
  expect_stderr "PR #7: no fix or escalation for the $1 verdict, labelled $2 and waiting on the owner; auto-merge off requested"
  expect_call 'pr view 7 -R soodoh/example --json autoMergeRequest --jq *'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
}

# expect_held_auto_merge_untouched VERDICT LABEL: the held PR's auto-merge was left as it was.
expect_held_auto_merge_untouched() {
  expect_stderr "PR #7: no fix or escalation for the $1 verdict, labelled $2 and waiting on the owner"
  expect_no_call 'pr view 7 -R soodoh/example --json autoMergeRequest*'
  expect_no_call 'pr merge *'
}

# changes below MAX_ROUNDS would dispatch fix on an unheld PR, so nothing is escalated.
t_review_changes_below_max_on_ready_for_human_pr_changes_nothing() {
  held_review_case changes review-held review-rounds-below-max
  expect_held_auto_merge_untouched changes ready-for-human
}

t_review_changes_below_max_on_agent_waiting_pr_changes_nothing() {
  held_review_case changes review-held-waiting review-rounds-below-max
  expect_held_auto_merge_untouched changes agent-waiting
}

# changes at MAX_ROUNDS would escalate on an unheld PR, so auto-merge goes off.
t_review_changes_at_max_on_ready_for_human_pr_turns_auto_merge_off_only() {
  held_review_case changes review-held review-rounds-at-max
  expect_held_auto_merge_off changes ready-for-human
}

t_review_changes_at_max_on_agent_waiting_pr_turns_auto_merge_off_only() {
  held_review_case changes review-held-waiting review-rounds-at-max
  expect_held_auto_merge_off changes agent-waiting
}

# An agent PR off agent/* would escalate on an unheld PR (see #183), so auto-merge goes off.
t_review_changes_below_max_off_an_agent_branch_on_a_held_pr_turns_auto_merge_off_only() {
  held_review_case changes review-held review-head-off-agent review-rounds-below-max
  expect_held_auto_merge_off changes ready-for-human
}

# A KIND that is neither agent nor renovate escalates on an unheld PR too.
t_review_changes_on_a_non_agent_held_pr_turns_auto_merge_off_only() {
  held_env=(KIND=other)
  held_review_case changes review-held
  held_env=()
  expect_held_auto_merge_off changes ready-for-human
}

t_review_human_on_ready_for_human_pr_turns_auto_merge_off_only() {
  held_review_case human review-held
  expect_held_auto_merge_off human ready-for-human
}

t_review_human_on_agent_waiting_pr_turns_auto_merge_off_only() {
  held_review_case human review-held-waiting
  expect_held_auto_merge_off human agent-waiting
}

# A pass that the protected-paths check turns into human is a human verdict.
t_review_protected_path_pass_on_ready_for_human_pr_turns_auto_merge_off_only() {
  held_review_case pass review-held review-protected-path
  expect_held_auto_merge_off human ready-for-human
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"title": "Needs a human decision"*'
}

t_review_protected_path_pass_on_agent_waiting_pr_turns_auto_merge_off_only() {
  held_review_case pass review-held-waiting review-protected-path
  expect_held_auto_merge_off human agent-waiting
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"title": "Needs a human decision"*'
}

# A held PR whose auto-merge is already off: nothing to disable.
t_review_human_on_held_pr_with_auto_merge_off_disables_nothing() {
  held_review_case human review-held escalate-auto-merge-off
  expect_stderr 'auto-merge is not enabled on #7'
  expect_no_call 'pr merge *'
}

# A failed --disable-auto on a held PR warns and is noted in the summary; the
# review step still succeeds, as it does in escalate.
t_review_human_on_held_pr_warns_when_disable_auto_fails() {
  held_review_case human review-held escalate-disable-auto-fails
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  expect_stderr '::warning::could not turn off auto-merge on #7: GraphQL: Resource not accessible by integration (disablePullRequestAutoMerge)'
}

# A passing review on a held PR publishes `success`, but turns auto-merge off
# first: once the required check is green, GitHub can merge between the calls.
expect_held_pass_turns_auto_merge_off_first() {
  expect_stderr "PR #7: auto-merge turned off before the approval, labelled $1 and waiting on the owner"
  has_line "$CASE_DIR/summary" "PR #7: auto-merge turned off before the approval, labelled $1 and waiting on the owner" ||
    fail "the hold is not in the step summary"
  expect_call 'pr view 7 -R soodoh/example --json labels --jq *'
  expect_call 'pr view 7 -R soodoh/example --json autoMergeRequest --jq *'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*"title": "Approved by agent review"*'
  expect_call_before 'pr merge 7 -R soodoh/example --disable-auto' 'api -X POST repos/soodoh/example/check-runs *'
}

t_review_pass_on_ready_for_human_pr_turns_auto_merge_off_before_the_check() {
  held_review_case pass review-held review-no-protected-path
  expect_held_pass_turns_auto_merge_off_first ready-for-human
}

t_review_pass_on_agent_waiting_pr_turns_auto_merge_off_before_the_check() {
  held_review_case pass review-held-waiting review-no-protected-path
  expect_held_pass_turns_auto_merge_off_first agent-waiting
}

# A held PR with auto-merge already off: nothing to disable, check still success.
t_review_pass_on_held_pr_with_auto_merge_off_disables_nothing() {
  held_review_case pass review-held escalate-auto-merge-off review-no-protected-path
  expect_stderr 'auto-merge is not enabled on #7'
  expect_no_call 'pr merge *'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
}

# A failed --disable-auto warns, and the check is still published as success.
t_review_pass_on_held_pr_warns_when_disable_auto_fails() {
  held_review_case pass review-held escalate-disable-auto-fails review-no-protected-path
  expect_stderr '::warning::could not turn off auto-merge on #7: GraphQL: Resource not accessible by integration (disablePullRequestAutoMerge)'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
}

# An unheld pass reads the labels and leaves auto-merge alone.
t_review_pass_on_an_unheld_pr_leaves_auto_merge_on() {
  fixtures review-no-protected-path review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass
  expect_status 0
  expect_call 'pr view 7 -R soodoh/example --json labels --jq *'
  expect_no_call 'pr view 7 -R soodoh/example --json autoMergeRequest*'
  expect_no_call 'pr merge *'
  expect_no_call 'workflow run *'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
}

# If the labels can't be read on a pass, warn and publish as before.
t_review_pass_warns_when_the_labels_cannot_be_read() {
  fixtures review-labels-unreadable review-no-protected-path review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=pass
  expect_status 0
  expect_stderr '::warning::could not read the labels of PR #7; not checking whether the owner holds it'
  expect_no_call 'pr merge *'
  expect_call 'api -X POST repos/soodoh/example/check-runs * <<< *"conclusion": "success"*'
}

# If the labels can't be read, the verdict is already published: warn, then
# follow up as before the hold rule.
t_review_unreadable_labels_warns_and_dispatches_fix() {
  fixtures review-labels-unreadable review-dispatch-fix review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=changes AGENT_DISPATCH_WORKFLOW=agents.yml
  expect_status 0
  expect_stderr '::warning::could not read the labels of PR #7; not checking whether the owner holds it'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=review'
}

t_review_error_does_not_read_labels() {
  fixtures review-result
  run scripts/review-result.sh "${review_env[@]}" VERDICT=error
  expect_status 0
  expect_no_call 'pr view *'
}

## .github/workflows/implement.yml: the "Check the PR and auto-merge" step
# implement_step [NAME=VALUE...]: extract the step's script with yq and run it
# as Actions does (bash -eo pipefail), with PR 7 open on the branch. The step
# sources scripts/lib/common.sh through AGENT_WORKFLOWS_DIR.
implement_step() {
  local yq
  yq="$("$ROOT/dev/yq-path.sh")" || { fail "no yq"; return; }
  {
    printf '#!/usr/bin/env bash\nset -eo pipefail\n'
    "$yq" '.jobs.check-pr.steps[] | select(.name == "Check the PR and auto-merge") | .run' \
      "$ROOT/.github/workflows/implement.yml"
  } >"$CASE_DIR/step.sh"
  [[ "$(wc -l <"$CASE_DIR/step.sh")" -gt 5 ]] || fail "the step's script was not found"
  chmod +x "$CASE_DIR/step.sh"
  env -i PATH="$CASE_DIR/bin:$PATH" HOME="$CASE_DIR" XDG_CACHE_HOME="$CACHE_HOME" RUNNER_TEMP="$CASE_DIR/runner" \
    GITHUB_STEP_SUMMARY="$CASE_DIR/summary" AGENT_WORKFLOWS_DIR="$ROOT" \
    STUB_GH_FIXTURES="${STUB_GH_FIXTURES:-}" STUB_GH_LOG="$CASE_DIR/gh.log" \
    REPO=soodoh/example NUMBER=7 BRANCH=agent/7-example CLAUDE_OUTCOME=success AUTO_MERGE=true \
    RUN_URL=https://github.com/soodoh/example/actions/runs/1 "$@" \
    "${timeout[@]}" "$CASE_DIR/step.sh" </dev/null >"$CASE_DIR/stdout" 2>"$CASE_DIR/stderr"
  status=$?
}

t_implement_step_turns_on_auto_merge_on_an_unheld_pr() {
  fixtures implement-pr review-result
  implement_step
  expect_status 0
  expect_call 'pr view 7 -R soodoh/example --json labels --jq *'
  expect_call 'pr merge 7 -R soodoh/example --auto --squash'
  expect_no_call 'pr merge 7 -R soodoh/example --disable-auto'
  has_line "$CASE_DIR/summary" 'Opened PR #7 for issue #7.' || fail "no summary line"
}

t_implement_step_leaves_auto_merge_off_on_an_agent_waiting_pr() {
  fixtures review-held-waiting implement-pr review-result
  implement_step
  expect_status 0
  expect_no_call 'pr merge 7 -R soodoh/example --auto*'
  expect_call 'pr view 7 -R soodoh/example --json autoMergeRequest --jq *'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  has_line "$CASE_DIR/summary" 'Opened PR #7 for issue #7. It is labelled agent-waiting and waiting on the owner, so auto-merge is off.' ||
    fail "the hold is not in the step summary"
}

t_implement_step_leaves_auto_merge_off_on_a_ready_for_human_pr() {
  fixtures review-held implement-pr review-result
  implement_step
  expect_status 0
  expect_no_call 'pr merge 7 -R soodoh/example --auto*'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  has_line "$CASE_DIR/summary" 'Opened PR #7 for issue #7. It is labelled ready-for-human and waiting on the owner, so auto-merge is off.' ||
    fail "the hold is not in the step summary"
}

# A held PR whose auto-merge is already off: nothing to disable.
t_implement_step_on_a_held_pr_with_auto_merge_off_disables_nothing() {
  fixtures review-held-waiting escalate-auto-merge-off implement-pr review-result
  implement_step
  expect_status 0
  expect_no_call 'pr merge *'
}

# auto-merge: false on an unheld PR: unchanged, auto-merge is turned off.
t_implement_step_with_auto_merge_false_turns_auto_merge_off_on_an_unheld_pr() {
  fixtures implement-pr review-result
  implement_step AUTO_MERGE=false
  expect_status 0
  expect_no_call 'pr merge 7 -R soodoh/example --auto*'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
}

# Labels that can't be read: don't turn auto-merge on, and turn it off.
t_implement_step_leaves_auto_merge_off_when_the_labels_cannot_be_read() {
  fixtures review-labels-unreadable implement-pr review-result
  implement_step
  expect_status 0
  expect_output '::warning::Could not read the labels of #7; leaving auto-merge off'
  expect_no_call 'pr merge 7 -R soodoh/example --auto*'
  expect_call 'pr merge 7 -R soodoh/example --disable-auto'
  has_line "$CASE_DIR/summary" 'Opened PR #7 for issue #7. Its labels could not be read, so auto-merge is off.' ||
    fail "the unreadable labels are not in the step summary"
}

# gate.sh pr-fix: a PR the owner holds is fixed only for reason=owner.
# gate_case DIR REASON: run `gate.sh pr-fix` on PR 7 through fixture DIR, with
# REASON in the environment (left out when empty, so it is truly unset). The
# gate's output is in $CASE_DIR/stdout.
gate_case() {
  fixtures "$1" gate-pr-fix
  script_args=(pr-fix soodoh/example 7)
  run scripts/gate.sh ${2:+REASON="$2"}
  script_args=()
}

t_gate_pr_fix_refuses_held_pr_unless_owner() {
  local dir label reason
  for dir in gate-pr-fix-held:ready-for-human gate-pr-fix-waiting:agent-waiting; do
    label="${dir#*:}"
    for reason in review ci conflict ""; do
      gate_case "${dir%%:*}" "$reason"
      expect_status 0
      expect_output 'ok=false'
      expect_output "reason=PR #7 is labelled '$label', so only reason=owner may fix it (fix reason: ${reason:-unset})"
    done
  done
}

t_gate_pr_fix_allows_held_pr_for_owner() {
  gate_case gate-pr-fix-held owner
  expect_status 0
  expect_output 'ok=true'
  expect_output 'tier=*'
  gate_case gate-pr-fix-waiting owner
  expect_status 0
  expect_output 'ok=true'
}

t_gate_pr_fix_allows_unheld_pr_for_any_reason() {
  local reason
  for reason in review ci conflict owner ""; do
    gate_case gate-pr-fix-unheld "$reason"
    expect_status 0
    expect_output 'ok=true'
    expect_output 'reason=PR #7 passed the fix guards'
  done
}

## scripts/app-token.sh and scripts/revoke-token.sh, against a stub curl

# stub_curl: put a curl in the case's bin that logs its argv (ARGV line), the
# URL and Authorization header from its -K config on stdin, and any
# --data-binary body to $CASE_DIR/curl.log. It answers the installation
# lookup (200), the token request (201, token ghs_STUBTOKEN) and the token
# revocation (HTTP $STUB_CURL_CODE, default 204), and fails anything else.
stub_curl() {
  cat >"$CASE_DIR/bin/curl" <<'STUB'
#!/usr/bin/env bash
log="${STUB_CURL_LOG:?}"
printf 'ARGV %s\n' "$*" >>"$log"
out=/dev/null data=""
while (($#)); do
  case "$1" in
    -o) out="$2"; shift ;;
    --data-binary) data="$2"; shift ;;
  esac
  shift
done
cfg="$(cat)"
url="$(sed -n 's/^url = "\(.*\)"$/\1/p' <<<"$cfg")"
printf 'URL %s\n' "$url" >>"$log"
sed -n 's/^header = "\(Authorization: .*\)"$/AUTH \1/p' <<<"$cfg" >>"$log"
[[ -z "$data" ]] || printf 'DATA %s\n' "$data" >>"$log"
case "$url" in
  */installation/token) code="${STUB_CURL_CODE:-204}" body="" ;;
  */repos/*/installation) code=200 body='{"id":42,"app_slug":"stub-agent"}' ;;
  */app/installations/42/access_tokens) code=201 body='{"token":"ghs_STUBTOKEN","expires_at":"2026-01-01T00:00:00Z"}' ;;
  *) echo "stub curl: unexpected URL $url" >&2; exit 7 ;;
esac
printf '%s' "$body" >"$out"
printf '%s' "$code"
STUB
  chmod +x "$CASE_DIR/bin/curl"
}

# app_key: a throwaway RSA key for app-token.sh to sign with.
app_key() { openssl genrsa 2048 2>/dev/null; }

t_app_token_mints_a_scoped_token() {
  stub_curl
  run scripts/app-token.sh APP_ID=123 APP_KEY="$(app_key)" GITHUB_REPOSITORY=soodoh/example \
    REPOSITORIES="other, example" PERMISSIONS="contents=write issues= pull-requests=read" \
    GITHUB_OUTPUT="$CASE_DIR/output" STUB_CURL_LOG="$CASE_DIR/curl.log"
  expect_status 0
  has_line "$CASE_DIR/curl.log" 'URL https://api.github.com/repos/soodoh/example/installation' ||
    fail "no installation lookup"
  has_line "$CASE_DIR/curl.log" 'DATA {"repositories":["example","other"],"permissions":{"contents":"write","pull_requests":"read"}}' ||
    fail "the token request is not scoped to the repositories and permissions"
  has_line "$CASE_DIR/curl.log" 'AUTH Authorization: Bearer *.*.*' || fail "no JWT in the curl config"
  [[ "$(cat "$CASE_DIR/output" 2>/dev/null)" == $'token=ghs_STUBTOKEN\napp-slug=stub-agent' ]] ||
    fail "GITHUB_OUTPUT is not exactly token and app-slug: $(cat "$CASE_DIR/output" 2>/dev/null)"
  has_line "$CASE_DIR/stdout" '::add-mask::ghs_STUBTOKEN' || fail "the token is not masked"
  if grep -q 'ghs_STUBTOKEN' < <(grep -v '^::add-mask::' "$CASE_DIR/stdout"); then fail "the token reached stdout"; fi
  if grep -q 'Bearer' < <(grep '^ARGV ' "$CASE_DIR/curl.log"); then fail "a credential is in curl's argv"; fi
}

t_app_token_refuses_unscoped_and_admin_permissions() {
  local pair
  stub_curl
  for pair in "contents= issues=|::error::PERMISSIONS is empty; *" \
    "contents=admin|::error::bad permission 'contents=admin'; *"; do
    run scripts/app-token.sh APP_ID=123 APP_KEY="$(app_key)" GITHUB_REPOSITORY=soodoh/example \
      PERMISSIONS="${pair%%|*}" GITHUB_OUTPUT="$CASE_DIR/output" STUB_CURL_LOG="$CASE_DIR/curl.log"
    expect_status 1
    expect_stderr "${pair#*|}"
  done
  [[ ! -s "$CASE_DIR/curl.log" ]] || fail "curl ran before the permissions were checked"
}

t_revoke_token_handles_each_status() {
  local code
  stub_curl
  for code in 204:"Revoked the App token." 401:"The App token was already revoked or expired." \
    500:"::warning::Could not revoke the App token (HTTP 500); it expires within the hour."; do
    run scripts/revoke-token.sh TOKEN=ghs_STUBTOKEN STUB_CURL_CODE="${code%%:*}" STUB_CURL_LOG="$CASE_DIR/curl.log"
    expect_status 0
    expect_stderr "${code#*:}"
  done
  has_line "$CASE_DIR/curl.log" 'ARGV *-X DELETE*' || fail "no DELETE"
  has_line "$CASE_DIR/curl.log" 'AUTH Authorization: Bearer ghs_STUBTOKEN' || fail "the token is not in the curl config"
  if grep -q 'ghs_STUBTOKEN' < <(grep '^ARGV ' "$CASE_DIR/curl.log"); then fail "the token is in curl's argv"; fi
  run scripts/revoke-token.sh TOKEN= STUB_CURL_LOG="$CASE_DIR/empty.log"
  expect_status 0
  expect_stderr "No token to revoke."
  [[ ! -e "$CASE_DIR/empty.log" ]] || fail "curl ran for an empty token"
}

## scripts/tailscale-authkey.sh, against a stub curl

# stub_ts_curl: a curl in the case's bin that logs its argv (ARGV line) and the
# URL, headers and body lines of its -K config on stdin to $CASE_DIR/curl.log.
# It answers the OAuth token request (HTTP $STUB_TOKEN_CODE, default 200, access
# token tskey-STUBACCESS) and the key request (HTTP $STUB_KEY_CODE, default 200,
# key tskey-auth-STUBKEY), and fails anything else.
stub_ts_curl() {
  cat >"$CASE_DIR/bin/curl" <<'STUB'
#!/usr/bin/env bash
log="${STUB_CURL_LOG:?}"
printf 'ARGV %s\n' "$*" >>"$log"
out=/dev/null
while (($#)); do
  case "$1" in
    -o) out="$2"; shift ;;
  esac
  shift
done
cfg="$(cat)"
printf 'CFG %s\n' "${cfg//$'\n'/ | }" >>"$log"
url="$(sed -n 's/^url = "\(.*\)"$/\1/p' <<<"$cfg")"
case "$url" in
  */api/v2/oauth/token)
    code="${STUB_TOKEN_CODE:-200}"
    if [[ "$code" == 200 ]]; then body='{"access_token":"tskey-STUBACCESS","token_type":"Bearer","expires_in":3600}'
    else body='{"error":"invalid_client","error_description":"client authentication failed"}'; fi ;;
  */api/v2/tailnet/-/keys)
    code="${STUB_KEY_CODE:-200}"
    if [[ "$code" == 200 ]]; then body='{"id":"k1","key":"tskey-auth-STUBKEY"}'
    else body='{"message":"requested tags [tag:other] are invalid or not permitted"}'; fi ;;
  *) echo "stub curl: unexpected URL $url" >&2; exit 7 ;;
esac
printf '%s' "$body" >"$out"
printf '%s' "$code"
STUB
  chmod +x "$CASE_DIR/bin/curl"
}

# run_authkey [NAME=VALUE...]: run tailscale-authkey.sh with a client and tags.
run_authkey() {
  run scripts/tailscale-authkey.sh TS_CLIENT_ID=client123 TS_SECRET=tskey-client-STUBSECRET \
    TAGS="tag:gha-agent, tag:other" GITHUB_OUTPUT="$CASE_DIR/output" STUB_CURL_LOG="$CASE_DIR/curl.log" "$@"
}

t_tailscale_authkey_mints_a_single_use_ephemeral_key() {
  stub_ts_curl
  run_authkey
  expect_status 0
  has_line "$CASE_DIR/curl.log" 'CFG url = "https://api.tailscale.com/api/v2/oauth/token"*grant_type=client_credentials*' ||
    fail "no client-credentials token request"
  has_line "$CASE_DIR/curl.log" 'CFG url = "https://api.tailscale.com/api/v2/tailnet/-/keys"*Authorization: Bearer tskey-STUBACCESS*' ||
    fail "the key request does not use the access token"
  has_line "$CASE_DIR/curl.log" '*\"reusable\":false,\"ephemeral\":true,\"preauthorized\":true,\"tags\":[\"tag:gha-agent\",\"tag:other\"]*' ||
    fail "the key is not single-use, ephemeral, preauthorized and tagged"
  has_line "$CASE_DIR/curl.log" '*\"expirySeconds\":600*' || fail "the key does not expire after 600s"
  [[ "$(cat "$CASE_DIR/output" 2>/dev/null)" == 'authkey=tskey-auth-STUBKEY' ]] ||
    fail "GITHUB_OUTPUT is not exactly the key: $(cat "$CASE_DIR/output" 2>/dev/null)"
  local secret
  for secret in tskey-client-STUBSECRET tskey-STUBACCESS tskey-auth-STUBKEY; do
    has_line "$CASE_DIR/stdout" "::add-mask::$secret" || fail "$secret is not masked"
    if grep -q "$secret" < <(grep -v '^::add-mask::' "$CASE_DIR/stdout" "$CASE_DIR/stderr"); then fail "$secret reached the log"; fi
    if grep -q "$secret" < <(grep '^ARGV ' "$CASE_DIR/curl.log"); then fail "$secret is in curl's argv"; fi
  done
}

t_tailscale_authkey_reports_the_status_and_message_without_secrets() {
  local pair
  stub_ts_curl
  for pair in "STUB_TOKEN_CODE=401|::error::Getting a Tailscale API token*HTTP 401: client authentication failed" \
    "STUB_KEY_CODE=403|::error::Creating the Tailscale auth key*HTTP 403: requested tags [tag:other] are invalid or not permitted"; do
    : >"$CASE_DIR/output"
    run_authkey "${pair%%|*}"
    expect_status 1
    expect_stderr "${pair#*|}"
    [[ ! -s "$CASE_DIR/output" ]] || fail "an output was written after a failure"
    if grep -q 'tskey-client-STUBSECRET' "$CASE_DIR/stderr"; then fail "the OAuth secret is in the error"; fi
  done
  # A refused token request stops before the key request.
  rm -f "$CASE_DIR/curl.log"
  run_authkey STUB_TOKEN_CODE=401
  if grep -q '/tailnet/-/keys' "$CASE_DIR/curl.log"; then fail "a key was requested without an access token"; fi
}

t_tailscale_authkey_rejects_bad_tags_and_expiry() {
  local pair
  stub_ts_curl
  for pair in "TAGS=gha-agent|::error::TAGS must be a comma-separated list of tags*" \
    "TAGS=,|::error::TAGS must be a comma-separated list of tags*" \
    "EXPIRY_SECONDS=5|::error::EXPIRY_SECONDS must be*"; do
    run_authkey "${pair%%|*}"
    expect_status 1
    expect_stderr "${pair#*|}"
  done
  [[ ! -s "$CASE_DIR/curl.log" ]] || fail "curl ran before the inputs were checked"
}

t_tailscale_authkey_rejects_a_credential_with_a_newline() {
  local pair
  stub_ts_curl
  for pair in "TS_SECRET=tskey-client-A"$'\n'"B" "TS_CLIENT_ID=client"$'\n'"123"; do
    run_authkey "$pair"
    expect_status 1
    expect_stderr "::error::a credential contains a newline*"
    # Nothing, not even a ::add-mask:: line, may carry part of the credential.
    [[ ! -s "$CASE_DIR/stdout" ]] || fail "stdout is not empty: $(cat "$CASE_DIR/stdout")"
  done
  [[ ! -s "$CASE_DIR/curl.log" ]] || fail "curl ran with a credential that has a newline"
}

## scripts/drop-root.sh

# Off a GitHub-hosted runner it must stop before any sudo call: it would delete
# the machine's own passwordless sudo rules.
t_drop_root_refuses_to_run_off_a_hosted_runner() {
  local env_args
  cat >"$CASE_DIR/bin/sudo" <<'STUB'
#!/usr/bin/env bash
echo "sudo $*" >>"$STUB_SUDO_LOG"
STUB
  chmod +x "$CASE_DIR/bin/sudo"
  for env_args in "" "GITHUB_ACTIONS=true" "GITHUB_ACTIONS=true RUNNER_ENVIRONMENT=self-hosted"; do
    # shellcheck disable=SC2086 # split into NAME=VALUE words on purpose
    run scripts/drop-root.sh $env_args STUB_SUDO_LOG="$CASE_DIR/sudo.log"
    expect_status 1
    expect_stderr '::error::drop-root.sh runs only on GitHub-hosted runners; *'
  done
  [[ ! -e "$CASE_DIR/sudo.log" ]] || fail "sudo ran: $(cat "$CASE_DIR/sudo.log")"
}

## Non-issue agent branches never get fix (#72)

# gate.sh pr-fix: only an issue branch (agent/<issue-number>-<slug>) is fixed.
t_gate_pr_fix_refuses_a_non_issue_agent_branch() {
  local reason
  for reason in review ci conflict owner ""; do
    gate_case gate-pr-fix-non-issue "$reason"
    expect_status 0
    expect_output 'ok=false'
    expect_output 'reason=PR #7 is on agent/skills-sync, not an issue branch (agent/<issue-number>-<slug>)'
  done
}

t_is_issue_branch_matches_the_implement_branch_shape() {
  local ref
  # shellcheck source=../scripts/lib/common.sh
  source "$ROOT/scripts/lib/common.sh"
  for ref in agent/72-keep-the-fix-agent-off agent/1-x agent/12-; do
    is_issue_branch "$ref" || fail "$ref should be an issue branch"
  done
  for ref in agent/skills-sync agent/72 agent/72x-foo agent/-72-foo skills-sync main feature/agent/72-foo xagent/72-foo ""; do
    ! is_issue_branch "$ref" || fail "$ref should not be an issue branch"
  done
}

t_ci_failure_skips_a_non_issue_agent_branch() {
  fixtures # none: the script must not call gh at all
  run scripts/ci-failure.sh DRY_RUN=1 REPO=soodoh/example HEAD_BRANCH=agent/skills-sync HEAD_SHA=deadbeef PR=7 RUN_ID=111 RUN_ATTEMPT=1
  expect_status 0
  expect_stderr '::notice::agent/skills-sync is not an agent/<issue-number>-<slug> branch; no fix agent runs on it'
  expect_no_output 'action=*'
  [[ ! -s "$CASE_DIR/gh.log" ]] || fail "gh was called"
  run scripts/ci-failure.sh REPO=soodoh/example HEAD_BRANCH=agent/skills-sync HEAD_SHA=deadbeef PR=7 RUN_ID=111 RUN_ATTEMPT=1
  expect_status 0
  expect_no_output 'action=*'
  [[ ! -s "$CASE_DIR/gh.log" ]] || fail "gh was called"
}

t_find_conflicts_skips_a_non_issue_agent_branch() {
  fixtures find-conflicts-non-issue
  run scripts/find-conflicts.sh "${conflict_env[@]}"
  expect_status 0
  expect_output 'conflicting='
  expect_stderr 'PR #7 skipped: agent/skills-sync is not an agent/<issue-number>-<slug> branch, so no fix agent runs on it'
  expect_no_call 'api *'
  expect_no_call 'pr comment *'
  expect_no_call 'pr edit *'
  expect_no_call 'workflow run *'
}

## ci-failure.sh: jobs that never got a runner (#262)

ci_env=(REPO=soodoh/example HEAD_BRANCH=agent/12-fix-it HEAD_SHA=abc123 PR=7 RUN_ID=111
  RUN_URL=https://github.com/soodoh/example/actions/runs/111 AGENT_DISPATCH_WORKFLOW=agents.yml)

# expect_ci_fix_dispatched: today's path, a fix dispatch and its marker comment.
expect_ci_fix_dispatched() {
  expect_status 0
  expect_output 'action=fix'
  expect_call 'workflow run agents.yml -R soodoh/example --ref main -f task=fix -f number=7 -f reason=ci'
  expect_call 'pr comment 7 -R soodoh/example --body <!-- agent:ci-fix -->\nCI failed on abc123 *attempt 1 of 2.'
  expect_no_call 'run rerun *'
}

t_ci_failure_reruns_jobs_that_never_got_a_runner() {
  fixtures ci-failure-jobs-never-started ci-failure-open
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=1
  expect_status 0
  expect_output 'action=rerun'
  expect_output 'pr=7'
  expect_call 'api --paginate repos/soodoh/example/actions/runs/111/attempts/1/jobs?per_page=100 --jq *'
  expect_call_count 1 'run rerun 111 -R soodoh/example --failed'
  expect_no_call 'api --paginate repos/soodoh/example/issues/7/comments*'
  expect_no_call 'pr comment *'
  expect_no_call 'workflow run *'
  has_line "$CASE_DIR/summary" 'PR #7: no runner picked up test (macOS bash 3.2), so the failed jobs of run 111 were re-run. No fix was dispatched.' ||
    fail "re-run not reported in the step summary"
}

t_ci_failure_comments_when_a_rerun_still_got_no_runner() {
  fixtures ci-failure-jobs-never-started ci-failure-open
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=2
  expect_status 0
  expect_output 'action=no-runner'
  expect_call 'api --paginate repos/soodoh/example/actions/runs/111/attempts/2/jobs?per_page=100 --jq *'
  expect_no_call 'run rerun *'
  expect_call_count 1 'pr comment *'
  expect_call 'pr comment 7 -R soodoh/example --body CI on abc123 failed only because no runner picked up test (macOS bash 3.2), *attempt 2: https://github.com/soodoh/example/actions/runs/111*'
  expect_no_call 'pr comment * --body <!-- agent:ci-fix -->*'
  expect_no_call 'workflow run *'
}

t_ci_failure_dry_run_names_the_rerun_without_writing() {
  fixtures ci-failure-jobs-never-started ci-failure-open
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=1 DRY_RUN=1
  expect_status 0
  expect_output 'action=rerun'
  expect_no_call 'run rerun *'
  expect_no_call 'pr comment *'
  expect_no_call 'workflow run *'
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=2 DRY_RUN=1
  expect_status 0
  expect_output 'action=no-runner'
  expect_no_call 'run rerun *'
  expect_no_call 'pr comment *'
  expect_no_call 'workflow run *'
}

t_ci_failure_rerun_failure_dispatches_no_fix() {
  fixtures ci-failure-jobs-never-started ci-failure-rerun-fails ci-failure-open
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=1
  expect_status 1
  expect_no_output 'action=*'
  expect_call 'run rerun 111 -R soodoh/example --failed'
  expect_stderr '::warning::re-running the failed jobs of run 111 failed; no fix was dispatched'
  expect_no_call 'pr comment *'
  expect_no_call 'workflow run *'
}

t_ci_failure_cancelled_job_with_steps_gets_a_fix() {
  fixtures ci-failure-jobs-cancelled-with-steps ci-failure-open
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=1
  expect_ci_fix_dispatched
}

t_ci_failure_real_failure_beside_a_never_started_job_gets_a_fix() {
  fixtures ci-failure-jobs-mixed ci-failure-open
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=1
  expect_ci_fix_dispatched
}

t_ci_failure_unreadable_jobs_get_a_fix() {
  fixtures ci-failure-jobs-unreadable ci-failure-open
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=1
  expect_ci_fix_dispatched
  expect_stderr '::warning::could not read the jobs of run 111 attempt 1; handling it as a code failure'
}

t_ci_failure_requires_a_numeric_run_id_and_attempt() {
  fixtures # none: the script must stop before any gh call
  run scripts/ci-failure.sh "${ci_env[@]}" RUN_ATTEMPT=x
  expect_status 1
  [[ ! -s "$CASE_DIR/gh.log" ]] || fail "gh was called"
}

## PreToolUse push hooks (scripts/block-*-push.sh, scripts/lib/push-hook.sh; #241, #247)

# run_hook SCRIPT DIR COMMAND [NAME=VALUE...]: run a PreToolUse hook like run
# does, from DIR, with the hook JSON of a Bash call of COMMAND on stdin.
run_hook() {
  local script="$1" dir="$2" cmd="$3"
  shift 3
  jq -n --arg c "$cmd" '{hook_event_name: "PreToolUse", tool_name: "Bash", tool_input: {command: $c}}' >"$CASE_DIR/hook.json"
  (cd "$dir" && env -i PATH="$CASE_DIR/bin:$PATH" HOME="$CASE_DIR" GIT_CONFIG_NOSYSTEM=1 \
    STUB_GH_FIXTURES="${STUB_GH_FIXTURES:-}" STUB_GH_LOG="$CASE_DIR/gh.log" "$@" \
    "${timeout[@]}" "$ROOT/$script" ${script_args[@]+"${script_args[@]}"} \
    <"$CASE_DIR/hook.json" >"$CASE_DIR/stdout" 2>"$CASE_DIR/stderr")
  status=$?
}

# marker CHAR: a conflict-marker run of seven CHARs, built at run time so this
# file holds no marker line for dev/lint.sh to find.
marker() { printf '%s%s%s%s%s%s%s' "$1" "$1" "$1" "$1" "$1" "$1" "$1"; }

# hook_repo: a scratch repo at $CASE_DIR/repo with a tracked README.md, an
# origin/main ref at its first commit and one branch commit on top of it.
hook_repo() {
  local repo="$CASE_DIR/repo"
  git init -q "$repo"
  printf 'title\n' >"$repo/README.md"
  git -C "$repo" add README.md
  git -C "$repo" -c user.name=t -c user.email=t@t commit -qm base
  git -C "$repo" update-ref refs/remotes/origin/main HEAD
  printf 'title\nmore\n' >"$repo/README.md"
  git -C "$repo" -c user.name=t -c user.email=t@t commit -qam branch
}

# conflicted FILE: write FILE with all three kinds of marker line left in it.
conflicted() {
  printf '%s\n' title "$(marker '<') HEAD" ours "$(marker '=')" theirs "$(marker '>') main" >"$1"
}

t_is_git_push_matches_only_a_push_command() {
  local cmd
  # shellcheck source=../scripts/lib/push-hook.sh
  source "$ROOT/scripts/lib/push-hook.sh"
  for cmd in "git push" "git push --force-with-lease" "git -C repo push origin HEAD" \
    "git commit -am x && git push" "make test; git push" $'git add -A\ngit push' "(git push)"; do
    is_git_push "$cmd" || fail "should be a push: $cmd"
  done
  for cmd in 'git commit -m "fix git push"' "git pushd" "git status" "echo git push" "gh pr view 7" ""; do
    ! is_git_push "$cmd" || fail "should not be a push: $cmd"
  done
}

t_closed_pr_hook_blocks_a_push_to_a_merged_or_closed_pr() {
  local pair
  hook_repo
  script_args=(7)
  for pair in merged:MERGED closed:CLOSED; do
    fixtures "pr-state-${pair%%:*}"
    run_hook scripts/block-closed-pr-push.sh "$CASE_DIR/repo" "git push --force-with-lease"
    expect_status 2
    expect_stderr "PR #7 is ${pair#*:}: it merged or closed during this run. Stop here: push nothing*don't edit the PR body*run notes*"
  done
  expect_call_count 2 'pr view 7 --json state --jq .state'
}

t_closed_pr_hook_lets_a_push_to_an_open_pr_through() {
  hook_repo
  script_args=(7)
  fixtures pr-state-open
  run_hook scripts/block-closed-pr-push.sh "$CASE_DIR/repo" "git push"
  expect_status 0
  expect_call 'pr view 7 --json state --jq .state'
  [[ ! -s "$CASE_DIR/stderr" ]] || fail "stderr is not empty"
}

t_closed_pr_hook_skips_other_commands_without_gh() {
  hook_repo
  script_args=(7)
  fixtures pr-state-merged
  run_hook scripts/block-closed-pr-push.sh "$CASE_DIR/repo" 'git commit -m "then git push"'
  expect_status 0
  [[ ! -s "$CASE_DIR/gh.log" ]] || fail "gh was called"
}

t_closed_pr_hook_fails_open_when_the_state_cant_be_read() {
  hook_repo
  script_args=(7)
  fixtures pr-state-error
  run_hook scripts/block-closed-pr-push.sh "$CASE_DIR/repo" "git push"
  expect_status 0
  expect_stderr 'block-closed-pr-push: could not read the state of PR #7; letting the push through unchecked.'
}

t_marker_hook_blocks_a_committed_marker() {
  hook_repo
  conflicted "$CASE_DIR/repo/README.md"
  git -C "$CASE_DIR/repo" -c user.name=t -c user.email=t@t commit -qam resolved
  fixtures # none: the hook makes no gh call
  run_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "git push --force-with-lease"
  expect_status 2
  expect_stderr 'Leftover merge-conflict marker lines on this branch (path:line):'
  expect_stderr '  README.md:2'
  expect_stderr '  README.md:4'
  expect_stderr '  README.md:6'
  expect_stderr "Remove them*run \`git push\` in a Bash call of its own*"
}

t_marker_hook_blocks_a_staged_marker_pushed_in_the_same_call() {
  hook_repo
  conflicted "$CASE_DIR/repo/README.md"
  git -C "$CASE_DIR/repo" add README.md
  fixtures
  run_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "git commit -am x && git push"
  expect_status 2
  expect_stderr '  README.md:2'
}

t_marker_hook_lets_whitespace_and_clean_branches_through() {
  hook_repo
  fixtures
  run_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "git push"
  expect_status 0
  [[ ! -s "$CASE_DIR/stderr" ]] || fail "a clean branch wrote to stderr"
  printf 'title  \nmore\n' >"$CASE_DIR/repo/README.md"
  git -C "$CASE_DIR/repo" -c user.name=t -c user.email=t@t commit -qam spaces
  run_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "git push"
  expect_status 0
  [[ ! -s "$CASE_DIR/stderr" ]] || fail "trailing whitespace wrote to stderr"
}

t_marker_hook_skips_other_commands() {
  local cmd
  hook_repo
  conflicted "$CASE_DIR/repo/README.md"
  git -C "$CASE_DIR/repo" -c user.name=t -c user.email=t@t commit -qam resolved
  fixtures
  for cmd in "git status" 'git commit -m "fix git push"'; do
    run_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "$cmd"
    expect_status 0
  done
}

t_marker_hook_fails_open_without_origin_main() {
  hook_repo
  git -C "$CASE_DIR/repo" update-ref -d refs/remotes/origin/main
  conflicted "$CASE_DIR/repo/README.md"
  fixtures
  run_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "git push"
  expect_status 0
  expect_stderr 'block-conflict-marker-push: could not find the merge base of origin/main and HEAD; letting the push through unchecked.'
}

## Multi-harness support (resolve-route.sh, agy hooks, normalized session-summary, tier:strong)

# run_agy_hook SCRIPT DIR COMMAND [NAME=VALUE...]: run a PreToolUse hook using
# agy's camelCase stdin payload (including cwd) from outside the repo dir so
# the test proves the hook changes into .cwd.
run_agy_hook() {
  local script="$1" dir="$2" cmd="$3"
  shift 3
  jq -n --arg c "$cmd" --arg cwd "$dir" \
    '{hookEventName: "PreToolUse", cwd: $cwd, toolCall: {id: "t1", name: "run_command", args: {CommandLine: $c}}}' >"$CASE_DIR/hook.json"
  (cd "$CASE_DIR" && env -i PATH="$CASE_DIR/bin:$PATH" HOME="$CASE_DIR" GIT_CONFIG_NOSYSTEM=1 \
    STUB_GH_FIXTURES="${STUB_GH_FIXTURES:-}" STUB_GH_LOG="$CASE_DIR/gh.log" "$@" \
    "${timeout[@]}" "$ROOT/$script" ${script_args[@]+"${script_args[@]}"} \
    <"$CASE_DIR/hook.json" >"$CASE_DIR/stdout" 2>"$CASE_DIR/stderr")
  status=$?
}

t_agy_push_hooks_speak_camel_case_and_respect_cwd() {
  hook_repo
  conflicted "$CASE_DIR/repo/README.md"
  git -C "$CASE_DIR/repo" -c user.name=t -c user.email=t@t commit -qam resolved
  fixtures
  run_agy_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "git push"
  expect_status 0
  [[ "$(jq -r '.decision' "$CASE_DIR/stdout")" == "deny" ]] || fail "expected deny decision: $(cat "$CASE_DIR/stdout")"
  [[ "$(jq -r '.reason' "$CASE_DIR/stdout")" == *"README.md:2"* ]] || fail "expected README.md:2 in reason"

  run_agy_hook scripts/block-conflict-marker-push.sh "$CASE_DIR/repo" "git status"
  expect_status 0
  [[ "$(jq -r '.decision' "$CASE_DIR/stdout")" == "allow" ]] || fail "expected allow decision: $(cat "$CASE_DIR/stdout")"

  script_args=(7)
  fixtures pr-state-merged
  run_agy_hook scripts/block-closed-pr-push.sh "$CASE_DIR/repo" "git push"
  script_args=()
  expect_status 0
  [[ "$(jq -r '.decision' "$CASE_DIR/stdout")" == "deny" ]] || fail "expected deny on merged PR: $(cat "$CASE_DIR/stdout")"
  [[ "$(jq -r '.reason' "$CASE_DIR/stdout")" == *"PR #7 is MERGED"* ]] || fail "expected MERGED in reason"
}

t_agy_policy_hook_enforces_read_only_and_disallowed_commands() {
  cat >"$CASE_DIR/policy.json" <<'JSON'
{"disallow_writes": true, "disallowed_command_prefixes": ["git push", "git commit", "bun"]}
JSON
  script_args=("$CASE_DIR/policy.json")

  jq -n '{hookEventName: "PreToolUse", toolCall: {name: "write_file", args: {Path: "a.txt"}}}' >"$CASE_DIR/hook.json"
  run_with_stdin() {
    env -i PATH="$CASE_DIR/bin:$PATH" HOME="$CASE_DIR" "${timeout[@]}" "$ROOT/scripts/agy-policy-hook.sh" "$CASE_DIR/policy.json" \
      <"$CASE_DIR/hook.json" >"$CASE_DIR/stdout" 2>"$CASE_DIR/stderr"
    status=$?
  }
  run_with_stdin
  expect_status 0
  [[ "$(jq -r '.decision' "$CASE_DIR/stdout")" == "deny" ]] || fail "write_file should be denied"

  jq -n '{hookEventName: "PreToolUse", toolCall: {name: "run_command", args: {CommandLine: "git status && git push origin HEAD"}}}' >"$CASE_DIR/hook.json"
  run_with_stdin
  expect_status 0
  [[ "$(jq -r '.decision' "$CASE_DIR/stdout")" == "deny" ]] || fail "chained git push should be denied"

  jq -n '{hookEventName: "PreToolUse", toolCall: {name: "run_command", args: {CommandLine: "git diff origin/main..HEAD"}}}' >"$CASE_DIR/hook.json"
  run_with_stdin
  expect_status 0
  [[ "$(jq -r '.decision' "$CASE_DIR/stdout")" == "allow" ]] || fail "git diff should be allowed"
  script_args=()
}

t_session_summary_supports_normalized_summary_file() {
  cat >"$CASE_DIR/summary.json" <<'JSON'
{
  "harness": "agy",
  "provider": "antigravity",
  "model": "gemini-4-neon-high",
  "outcome": "success",
  "turns": 3,
  "cost_usd": null,
  "usage": {"total_tokens": 12345},
  "permission_denials": [{"tool_name": "run_command", "tool_input": {"CommandLine": "git push"}}],
  "final_message": "Review complete."
}
JSON
  run scripts/session-summary.sh "SUMMARY_FILE=$CASE_DIR/summary.json"
  expect_status 0
  expect_output 'Harness: agy, provider: antigravity, model: gemini-4-neon-high, Outcome: success, turns: 3, tokens: 12345'
  expect_output '- run_command: git push'
  expect_output 'Review complete.'
}

write_gateway_fixtures() {
  cat >"$CASE_DIR/v1.json" <<'JSON'
{"data": [{"id": "claude-opus-5-5"}, {"id": "claude-sonnet-5-5"}]}
JSON
  cat >"$CASE_DIR/v1beta.json" <<'JSON'
{"models": [{"name": "models/gemini-4-neon-high"}, {"name": "models/gemini-4-carbon-high"}]}
JSON
}

t_resolve_route_selects_evenly_across_all_eligible_models_for_tier() {
  write_gateway_fixtures
  # Both claude:anthropic and agy:antigravity are enabled and available, so both
  # are eligible and selected evenly (seed 0 -> index 0, seed 1 -> index 1).
  run scripts/resolve-route.sh STAGE=implement TIER=standard SELECTION_SEED=0 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 0
  expect_output 'route=claude:anthropic'
  expect_output 'harness=claude'
  expect_output 'model=claude-sonnet-5-5'
  expect_output 'route_candidates_eligible=2'

  run scripts/resolve-route.sh STAGE=implement TIER=standard SELECTION_SEED=1 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 0
  expect_output 'route=agy:antigravity'
  expect_output 'harness=agy'
  expect_output 'model=gemini-4-carbon-high'
  expect_output 'route_candidates_eligible=2'

  # Same even selection for strong tier.
  run scripts/resolve-route.sh STAGE=review TIER=strong SELECTION_SEED=0 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 0
  expect_output 'model=claude-opus-5-5'

  run scripts/resolve-route.sh STAGE=review TIER=strong SELECTION_SEED=1 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 0
  expect_output 'model=gemini-4-neon-high'
}

t_resolve_route_disqualifies_unavailable_gateway_protocol_and_uses_remaining() {
  write_gateway_fixtures
  # If /v1beta/models is unavailable (e.g. before home-lab opens /v1beta on 9443),
  # agy:antigravity is disqualified and claude:anthropic is chosen regardless of seed.
  run scripts/resolve-route.sh STAGE=implement TIER=standard SELECTION_SEED=1 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/missing-v1beta.json"
  expect_status 0
  expect_output 'route=claude:anthropic'
  expect_output 'route_candidates_eligible=1'
}

t_resolve_route_excludes_anthropic_at_90_percent_and_uses_antigravity() {
  write_gateway_fixtures
  cat >"$CASE_DIR/usage.json" <<'JSON'
{
  "schema": 1,
  "generatedAt": 1765430000000,
  "providers": [
    {
      "id": "anthropic",
      "auth": "ok",
      "stale": false,
      "accounts": [{"id": "a1", "windows": [{"id": "five_hour", "label": "5-hour", "usedPercent": 92, "scoped": false}]}]
    },
    {
      "id": "antigravity",
      "auth": "ok",
      "stale": false,
      "accounts": [{"id": "g1", "windows": [], "balance": {"kind": "left", "usd": 55, "limitUsd": 100, "spentUsd": 45}}]
    }
  ]
}
JSON
  # Even with seed 0 (which would pick index 0 if both were eligible), only agy is eligible.
  run scripts/resolve-route.sh STAGE=implement TIER=strong SELECTION_SEED=0 \
    "USAGE_STATUS_FILE=$CASE_DIR/usage.json" NOW_EPOCH=1765430100 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 0
  expect_output 'route=agy:antigravity'
  expect_output 'harness=agy'
  expect_output 'provider=antigravity'
  expect_output 'model=gemini-4-neon-high'
  expect_output 'route_candidates_eligible=1'
}

t_resolve_route_disqualifies_antigravity_at_90_usd_and_fails_when_all_capped() {
  write_gateway_fixtures
  cat >"$CASE_DIR/usage.json" <<'JSON'
{
  "schema": 1,
  "generatedAt": 1765430000000,
  "providers": [
    {
      "id": "anthropic",
      "auth": "ok",
      "stale": false,
      "accounts": [{"id": "a1", "windows": [{"id": "seven_day", "label": "Weekly", "usedPercent": 90, "scoped": false}]}]
    },
    {
      "id": "antigravity",
      "auth": "ok",
      "stale": false,
      "accounts": [{"id": "g1", "windows": [], "balance": {"kind": "left", "usd": 10, "limitUsd": 100, "spentUsd": 90}}]
    }
  ]
}
JSON
  run scripts/resolve-route.sh STAGE=implement TIER=standard \
    "USAGE_STATUS_FILE=$CASE_DIR/usage.json" NOW_EPOCH=1765430100 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 1
  # shellcheck disable=SC2016 # literal dollar signs in expected error message
  expect_stderr '*Weekly at 90% >= 90%*spend $90 >= $90*'
}

t_resolve_route_fails_closed_on_stale_or_unreadable_usage_snapshot() {
  write_gateway_fixtures
  cat >"$CASE_DIR/usage.json" <<'JSON'
{
  "schema": 1,
  "generatedAt": 1765400000000,
  "providers": [
    {"id": "anthropic", "auth": "ok", "stale": false, "accounts": [{"id": "a1", "windows": [{"id": "five_hour", "usedPercent": 10}]}]},
    {"id": "antigravity", "auth": "ok", "stale": false, "accounts": [{"id": "g1", "windows": [], "balance": {"kind": "left", "usd": 90, "limitUsd": 100, "spentUsd": 10}}]}
  ]
}
JSON
  run scripts/resolve-route.sh STAGE=implement TIER=standard \
    "USAGE_STATUS_FILE=$CASE_DIR/usage.json" NOW_EPOCH=1765430100 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 1
  expect_stderr '*usage snapshot is stale*'

  run scripts/resolve-route.sh STAGE=implement TIER=standard \
    "USAGE_STATUS_FILE=$CASE_DIR/missing.json" NOW_EPOCH=1765430100 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 1
  expect_stderr '*failing closed for budgeted provider anthropic*'
}

t_resolve_route_supports_harness_override_and_expired_windows() {
  write_gateway_fixtures
  # An expired window (resetAt <= now) counts as unused; multi-account passes if one account is healthy.
  cat >"$CASE_DIR/usage.json" <<'JSON'
{
  "schema": 1,
  "generatedAt": 1765430000000,
  "providers": [
    {
      "id": "anthropic",
      "auth": "ok",
      "stale": false,
      "accounts": [
        {"id": "a1", "signIn": true, "windows": []},
        {"id": "a2", "windows": [{"id": "five_hour", "usedPercent": 100, "resetAt": 1765429000000, "scoped": false}]}
      ]
    },
    {
      "id": "antigravity",
      "auth": "ok",
      "stale": false,
      "accounts": [{"id": "g1", "windows": [], "balance": {"kind": "left", "usd": 80, "limitUsd": 100, "spentUsd": 20}}]
    }
  ]
}
JSON
  run scripts/resolve-route.sh STAGE=smoke TIER=strong HARNESS_OVERRIDE=agy \
    "USAGE_STATUS_FILE=$CASE_DIR/usage.json" NOW_EPOCH=1765430100 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 0
  expect_output 'route=agy:antigravity'
  expect_output 'model=gemini-4-neon-high'
  expect_output 'route_candidates_eligible=1'

  run scripts/resolve-route.sh STAGE=smoke TIER=strong HARNESS_OVERRIDE=claude \
    "USAGE_STATUS_FILE=$CASE_DIR/usage.json" NOW_EPOCH=1765430100 \
    "MODELS_V1_FILE=$CASE_DIR/v1.json" "MODELS_V1BETA_FILE=$CASE_DIR/v1beta.json"
  expect_status 0
  expect_output 'route=claude:anthropic'
  expect_output 'model=claude-opus-5-5'
  expect_output 'route_candidates_eligible=1'
}

# Case names on the command line may carry the t_ prefix or not. Check them all
# before running any, so a typo fails at once instead of as a case failure.
if (($#)); then
  cases=()
  unknown=0
  for name in "$@"; do
    name="${name#t_}"
    if declare -F "t_$name" >/dev/null; then
      cases+=("$name")
    else
      echo "dev/test.sh: no case t_$name" >&2
      unknown=1
    fi
  done
  ((unknown == 0)) || exit 1
else
  cases=()
  while read -r name; do cases+=("$name"); done < <(declare -F | sed -n "s/^declare -f t_//p")
fi
failed=0
for name in "${cases[@]}"; do
  run_case "$name" || failed=$((failed + 1))
done
echo "${#cases[@]} cases, $failed failed"
((failed == 0))
