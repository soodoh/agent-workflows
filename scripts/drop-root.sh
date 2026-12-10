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
#   3. Install the rootless Docker extras that match `dockerd --version`, from
#      download.docker.com's static docker-rootless-extras-<version>.tgz:
#      rootlesskit at /usr/bin/rootlesskit, the only path the image's own
#      AppArmor profile (/etc/apparmor.d/rootlesskit) lets create user
#      namespaces, and dockerd-rootless.sh in /usr/local/bin. No AppArmor or
#      sysctl setting changes. rootless-docker.sh starts the daemon after this
#      script. If the install fails it warns, and the session gets no Docker.
#   4. Stop the rootful Docker daemon and its socket. Leaving the docker group
#      is not enough: running processes keep the group they started with.
#   5. Lock the runner install (lib/runner-lock.sh): everything under the
#      highest renamable directory above the worker's install and above its
#      externals (~/actions-runner and /opt/runner-cache on the hosted images)
#      becomes root-owned, except _diag, and each of those two directories is
#      bind-mounted read-only over itself. The runner's credential files become
#      root:root 600, and the setuid-root FUSE mount helpers lose their setuid
#      bit. Otherwise the session could change an assembly the worker loads
#      later, or the node binary it starts for later steps and post steps, and
#      run code next to the job's secrets.
#   6. Delete every sudoers drop-in with a NOPASSWD rule, and fail if
#      /etc/sudoers itself has one.
# Then check from the runner user that sudo, the rootful Docker socket, the
# ptrace_scope, the core dump setting and the runner install lock are as above,
# and exit 1 if any isn't, so no session starts with root or with a writable
# runner install.
#
# Root work in a consumer repo belongs in AGENT_SETUP_COMMAND, which runs
# before this script. Nothing may write to the runner install or its externals
# after this script.
#
# It refuses to run anywhere but a GitHub-hosted runner: elsewhere it would
# delete the machine's own passwordless sudo rules. Don't dry-run it locally.
#
# Environment:
#   GITHUB_ACTIONS      must be true (set by Actions)
#   RUNNER_ENVIRONMENT  must be github-hosted (set by Actions)
# Needs curl and tar, and network access to download.docker.com for step 3;
# ps, find and mount for step 5.
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"
# shellcheck source=lib/runner-lock.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/runner-lock.sh"

[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted ]] ||
  die "drop-root.sh runs only on GitHub-hosted runners; it deletes the machine's passwordless sudo rules"

# Step 3. Returns 1, after a warning, when anything fails; the caller goes on.
install_rootless_extras() {
  local version arch dir f target
  if ! command -v dockerd >/dev/null; then
    warn "no dockerd on the runner"
    return 1
  fi
  version="$(dockerd --version | sed -n 's/^Docker version \([0-9][0-9.]*\).*/\1/p')"
  if [[ -z "$version" ]]; then
    warn "could not read the Docker version from: $(dockerd --version 2>&1)"
    return 1
  fi
  # download.docker.com names its directories like uname -m: x86_64, aarch64.
  arch="$(uname -m)"
  dir="$(mktemp -d)"
  if ! curl -fsSL --retry 2 --max-time 120 \
    "https://download.docker.com/linux/static/stable/$arch/docker-rootless-extras-$version.tgz" |
    tar -xz -C "$dir"; then
    warn "could not download docker-rootless-extras-$version.tgz for $arch"
    rm -rf "$dir"
    return 1
  fi
  for f in "$dir"/docker-rootless-extras/*; do
    target=/usr/local/bin/
    [[ "${f##*/}" != rootlesskit ]] || target=/usr/bin/rootlesskit
    if ! sudo install -m 0755 -o root -g root "$f" "$target"; then
      warn "could not install ${f##*/} to $target"
      rm -rf "$dir"
      return 1
    fi
  done
  rm -rf "$dir"
  if [[ ! -x /usr/bin/rootlesskit ]] || ! command -v dockerd-rootless.sh >/dev/null; then
    warn "docker-rootless-extras-$version.tgz had no rootlesskit or dockerd-rootless.sh"
    return 1
  fi
  log "Installed the Docker $version rootless extras (rootlesskit at /usr/bin/rootlesskit)."
}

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

  install_rootless_extras || warn "Sessions will run without Docker: the rootless Docker extras did not install."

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

  runner_paths || die "could not find the Runner.Worker this step runs under, or its externals"
  runner_lock || die "could not lock the runner install"

  if sudo grep -Eq '^[^#]*NOPASSWD' /etc/sudoers; then
    die "/etc/sudoers itself grants passwordless sudo; not removing it"
  fi
  # This removes the rule sudo runs under, so no sudo call after it works.
  sudo find /etc/sudoers.d -maxdepth 1 -type f -exec grep -qE '^[^#]*NOPASSWD' {} \; -print -delete |
    sed 's/^/Removed /' >&2
  sudo -K 2>/dev/null || true
fi

# Fail closed: no session starts while either route still works. The Docker
# check names the rootful socket, so a DOCKER_HOST for rootless Docker can't
# change its result.
fail=0
if sudo -n true 2>/dev/null; then
  warn "sudo -n true still succeeds"
  fail=1
fi
if command -v docker >/dev/null && timeout 20 docker -H "$ROOTFUL_DOCKER_SOCKET" ps >/dev/null 2>&1; then
  warn "docker ps on the rootful socket still succeeds"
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
if ! runner_paths; then
  warn "could not find the Runner.Worker this step runs under, or its externals"
  fail=1
elif ! lock_out="$(runner_lock_checks)"; then
  sed -n 's/^bad /::warning::/p' <<<"$lock_out" >&2
  fail=1
fi
((fail == 0)) || die "could not drop root and lock the runner install before the session"
log "Dropped root: sudo and the rootful Docker socket fail, ptrace_scope=$scope, core dumps are discarded."
log "Locked the runner install: ${LOCK_POINTS[*]} are read-only to the session."
