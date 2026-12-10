#!/usr/bin/env bash
# Take root away from the runner user before the agent session starts.
#
# The runner worker runs as `runner`, like the session, and its memory holds
# every secret the job references, including the Agent App private key. With
# root (passwordless sudo, or the Docker daemon) the session could read that
# memory. Without root, kernel.yama.ptrace_scope >= 1 keeps a process out of
# its ancestors' memory, and the worker is an ancestor of the session.
#
# In order, while sudo still works:
#   1. Make sure ptrace_scope is at least 1.
#   2. Discard core dumps (kernel.core_pattern = |/bin/false). Otherwise the
#      session could crash a process it owns and read the dump, which
#      systemd-coredump makes readable to that process's user.
#   3. Stop the Docker daemon and its socket. Leaving the docker group is not
#      enough: running processes keep the group they started with.
#   4. Delete every sudoers drop-in with a NOPASSWD rule, and fail if
#      /etc/sudoers itself has one.
# Then check from the runner user that sudo and docker fail, and exit 1 if
# either still works, so no session starts with root.
#
# Root work in a consumer repo belongs in AGENT_SETUP_COMMAND, which runs
# before this script.
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

if ! sudo -n true 2>/dev/null; then
  log "sudo is already unavailable; checking the rest."
else
  scope="$(cat /proc/sys/kernel/yama/ptrace_scope 2>/dev/null || echo missing)"
  if [[ "$scope" == missing ]]; then
    die "kernel.yama.ptrace_scope is missing; without Yama the session could read the worker's memory"
  elif ((scope < 1)); then
    sudo sysctl -q -w kernel.yama.ptrace_scope=1
  fi

  sudo sysctl -q -w 'kernel.core_pattern=|/bin/false'

  if systemctl list-unit-files docker.service docker.socket >/dev/null 2>&1; then
    sudo systemctl stop docker.socket docker.service 2>/dev/null || true
  fi
  # A socket left behind (or one the units don't own) is made root-only.
  for sock in /var/run/docker.sock /run/docker.sock; do
    if [[ -e "$sock" ]]; then
      sudo chown root:root "$sock"
      sudo chmod 600 "$sock"
    fi
  done

  if sudo grep -Eq '^[^#]*NOPASSWD' /etc/sudoers; then
    die "/etc/sudoers itself grants passwordless sudo; not removing it"
  fi
  # This removes the rule sudo runs under, so no sudo call after it works.
  sudo find /etc/sudoers.d -maxdepth 1 -type f -exec grep -qE '^[^#]*NOPASSWD' {} \; -print -delete |
    sed 's/^/Removed /' >&2
  sudo -K 2>/dev/null || true
fi

# Fail closed: no session starts while either route still works.
fail=0
if sudo -n true 2>/dev/null; then
  warn "sudo -n true still succeeds"
  fail=1
fi
if command -v docker >/dev/null && timeout 20 docker ps >/dev/null 2>&1; then
  warn "docker ps still succeeds"
  fail=1
fi
scope="$(cat /proc/sys/kernel/yama/ptrace_scope 2>/dev/null || echo 0)"
if ((scope < 1)); then
  warn "kernel.yama.ptrace_scope is $scope"
  fail=1
fi
if [[ "$(cat /proc/sys/kernel/core_pattern)" != '|/bin/false' ]]; then
  warn "core dumps are still written ($(cat /proc/sys/kernel/core_pattern))"
  fail=1
fi
((fail == 0)) || die "could not drop root before the session"
log "Dropped root: sudo and docker fail, ptrace_scope=$scope, core dumps are discarded."
