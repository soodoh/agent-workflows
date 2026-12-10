# shellcheck shell=bash
# Lock the runner install against the session. Source this file after
# common.sh; don't run it. drop-root.sh applies the lock while sudo still works
# and checks it as runner; smoke.sh checks it again from a later step.
#
# The worker that runs the job holds every secret the job references. It loads
# assemblies from <install>/bin (most of them aren't loaded yet when the
# session starts, and some load only after it) and starts <install>/externals/node*/bin/node for every
# later JS step and post step. Both trees belong to `runner`, the session's
# user, and `runner` can write to the directory above each of them (~, and
# /opt, which is mode 777), so it could also move a tree aside and put its own
# copy at the same path. Each tree's lock point is the highest directory on
# its path whose parent `runner` can write or owns (~/actions-runner and
# /opt/runner-cache on the hosted images). runner_lock closes this:
#   - Every file and directory under each lock point becomes root:root and
#     loses group and other write, except <install>/_diag, which the worker and
#     listener write their logs to. Ownership is what stops writes through
#     /proc/<worker>/cwd, which `runner` can open (Yama only stops attaching)
#     and which reaches the worker's bin/ on the original mount, not the
#     read-only one.
#   - The runner's credential files (.credentials, .credentials_rsaparams,
#     .runner, .agent) become root:root 600.
#   - Each lock point is bind-mounted read-only over itself. Renaming a mount
#     point fails with EBUSY, and above the lock point no parent is writable,
#     so no directory on either path can be renamed. _diag is bind-mounted
#     read-write on top.
#   - The setuid-root FUSE mount helpers in LOCK_HELPER_DIRS (fusermount*,
#     ntfs-3g*, lowntfs-3g*) lose the setuid bit. With them, `runner` can
#     mount its own filesystem over a directory it owns, such as ~, above the
#     install's lock point, and the worker would load from that.
# The evidence is in docs/agents/actions-behaviour.md, "The runner install
# after root is dropped".

# Set by runner_paths:
#   LOCK_WORKER     pid of the Runner.Worker this process runs under
#   LOCK_BIN        directory of the worker's executable
#   LOCK_INSTALL    the runner install, LOCK_BIN's parent
#   LOCK_EXTERNALS  <install>/externals with symlinks resolved
#   LOCK_POINTS     the lock point of LOCK_INSTALL, then that of
#                   LOCK_EXTERNALS unless the first already contains it
# runner_lock_checks sets LOCK_FAILED to 1 when any check is bad.
LOCK_FAILED=0
LOCK_WORKER=""
LOCK_BIN=""
LOCK_INSTALL=""
LOCK_EXTERNALS=""
LOCK_POINTS=()
LOCK_CREDENTIALS=(.credentials .credentials_rsaparams .runner .agent)
# Where the image installs mount helpers. A scan of all of / takes over two
# minutes on a fresh hosted runner.
LOCK_HELPER_DIRS=(/usr/bin /usr/sbin /usr/local/bin /usr/local/sbin)

# fuse_helpers: print the setuid-root FUSE mount helpers in LOCK_HELPER_DIRS.
fuse_helpers() {
  find "${LOCK_HELPER_DIRS[@]}" -maxdepth 1 \( -name 'fusermount*' -o -name 'ntfs-3g*' -o -name 'lowntfs-3g*' \) \
    -type f -perm -4000 -user root 2>/dev/null || true
}

# lock_point DIR: the highest directory on the path to DIR whose parent the
# caller can write, or owns and so could make writable, so could rename it; DIR
# itself when there is none.
lock_point() {
  local dir="$1" top="$1" parent
  while [[ "$dir" != / ]]; do
    parent="$(dirname "$dir")"
    [[ ! -w "$parent" && ! -O "$parent" ]] || top="$dir"
    dir="$parent"
  done
  printf '%s\n' "$top"
}

# runner_paths: find the worker, its install and externals, and the lock
# points, from /proc; nothing is hardcoded. Returns 1 when this process doesn't
# run under a Runner.Worker.
runner_paths() {
  local pid=$$ comm exe point
  LOCK_WORKER=""
  while [[ -n "$pid" ]] && ((pid > 1)); do
    comm="$(ps -o comm= -p "$pid" 2>/dev/null)" || break
    if [[ "$comm" == Runner.Worker ]]; then
      LOCK_WORKER="$pid"
      break
    fi
    pid="$(ps -o ppid= -p "$pid" 2>/dev/null | tr -d ' ')"
  done
  [[ -n "$LOCK_WORKER" ]] || return 1
  exe="$(readlink -f "/proc/$LOCK_WORKER/exe")" && [[ -n "$exe" ]] || return 1
  LOCK_BIN="$(dirname "$exe")"
  LOCK_INSTALL="$(dirname "$LOCK_BIN")"
  LOCK_EXTERNALS="$(readlink -f "$LOCK_INSTALL/externals")" && [[ -d "$LOCK_EXTERNALS" ]] || return 1
  LOCK_POINTS=("$(lock_point "$LOCK_INSTALL")")
  point="$(lock_point "$LOCK_EXTERNALS")"
  [[ "$point/" == "${LOCK_POINTS[0]}/"* ]] || LOCK_POINTS+=("$point")
}

# runner_lock: apply the lock. Needs runner_paths first, and sudo. Returns 1
# as soon as a step fails, whether or not the caller has set -e.
runner_lock() {
  local point f helper diag="$LOCK_INSTALL/_diag"
  for point in "${LOCK_POINTS[@]}"; do
    # -h and ! -type l: change symlinks themselves, never what they point to.
    sudo find "$point" -path "$diag" -prune -o -exec chown -h root:root {} + || return 1
    sudo find "$point" -path "$diag" -prune -o ! -type l -exec chmod go-w {} + || return 1
  done
  for f in "${LOCK_CREDENTIALS[@]}"; do
    if [[ -e "$LOCK_INSTALL/$f" ]]; then sudo chmod 600 "$LOCK_INSTALL/$f" || return 1; fi
  done
  for point in "${LOCK_POINTS[@]}"; do
    sudo mount --bind "$point" "$point" || return 1
    sudo mount -o remount,bind,ro "$point" || return 1
  done
  # A bind mount copies the read-only flag of the mount it comes from.
  if [[ -d "$diag" ]]; then
    sudo mount --bind "$diag" "$diag" || return 1
    sudo mount -o remount,bind,rw "$diag" || return 1
  fi
  while IFS= read -r helper; do sudo chmod u-s "$helper" || return 1; done < <(fuse_helpers)
}

_lock_check() {
  if [[ "$1" == ok ]]; then
    printf 'ok %s\n' "$2"
  else
    printf 'bad %s\n' "$2"
    LOCK_FAILED=1
  fi
}

# _lock_dir DIR FILE: DIR takes no new file and FILE can't be opened for
# writing. FILE is opened for appending and nothing is written.
_lock_dir() {
  local dir="$1" file="$2" probe="$1/.runner-lock-check"
  if (: >"$probe") 2>/dev/null; then
    rm -f "$probe"
    _lock_check bad "runner can create files in $dir"
  else
    _lock_check ok "runner can't create files in $dir"
  fi
  if [[ -z "$file" ]]; then
    _lock_check bad "no file in $dir to test writing with"
  elif (: >>"$file") 2>/dev/null; then
    _lock_check bad "runner can write to $file"
  else
    _lock_check ok "runner can't write to $file"
  fi
}

# _lock_rename DIR: DIR can't be renamed. A rename that works is undone.
_lock_rename() {
  if mv -T "$1" "$1.runner-lock-check" 2>/dev/null; then
    mv -T "$1.runner-lock-check" "$1"
    _lock_check bad "runner can rename $1"
  else
    _lock_check ok "runner can't rename $1"
  fi
}

# runner_lock_checks: test the lock as runner. Needs runner_paths first.
# Prints one line per check, "ok <what>" or "bad <what>", and returns 1 when
# any is bad.
runner_lock_checks() {
  local point dir node f file found
  LOCK_FAILED=0
  # A file the worker hasn't exec'd: writing to a running executable fails
  # with ETXTBSY whether or not it is locked.
  file="$(find "$LOCK_BIN" -maxdepth 1 -type f ! -name 'Runner.*' -print -quit 2>/dev/null)"
  _lock_dir "$LOCK_BIN" "$file"
  # The worker's working directory is its bin/, on the mount below the lock.
  dir="/proc/$LOCK_WORKER/cwd"
  _lock_dir "$dir" "${file:+$dir/$(basename "$file")}"
  # Every directory from each tree up to its lock point; above the lock point
  # no parent is writable, by lock_point's definition.
  for dir in "$LOCK_BIN" "$LOCK_EXTERNALS"; do
    point="$(lock_point "$dir")"
    while :; do
      _lock_rename "$dir"
      [[ "$dir" != "$point" && "$dir" != / ]] || break
      dir="$(dirname "$dir")"
    done
    if umount "$point" 2>/dev/null; then
      _lock_check bad "runner can unmount $point"
    else
      _lock_check ok "runner can't unmount $point"
    fi
  done
  # Each node*/bin and node* below externals, which the loop above covers.
  found=0
  while IFS= read -r node; do
    found=1
    dir="$(dirname "$node")"
    _lock_dir "$dir" "$node"
    while [[ "$dir" != "$LOCK_EXTERNALS" && "$dir" != / ]]; do
      _lock_rename "$dir"
      dir="$(dirname "$dir")"
    done
  done < <(find "$LOCK_EXTERNALS" -mindepth 3 -maxdepth 3 -path '*/bin/node' -type f 2>/dev/null)
  ((found)) || _lock_check bad "no node*/bin/node in $LOCK_EXTERNALS to test"
  # .credentials must exist, so a runner that moved its files can't pass.
  if [[ ! -e "$LOCK_INSTALL/.credentials" ]]; then
    _lock_check bad "no .credentials in $LOCK_INSTALL to test"
  fi
  found=""
  for f in "${LOCK_CREDENTIALS[@]}"; do
    [[ ! -e "$LOCK_INSTALL/$f" || ! -r "$LOCK_INSTALL/$f" ]] || found+=" $f"
  done
  if [[ -n "$found" ]]; then
    _lock_check bad "runner can read$found in $LOCK_INSTALL"
  else
    _lock_check ok "runner can't read the runner's credential files"
  fi
  found="$(fuse_helpers | tr '\n' ' ')"
  if [[ -n "$found" ]]; then
    _lock_check bad "setuid-root FUSE helpers remain: $found"
  else
    _lock_check ok "no setuid-root FUSE helper"
  fi
  ((LOCK_FAILED == 0))
}
