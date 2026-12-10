#!/usr/bin/env bash
# Start rootless Docker for the session, after drop-root.sh has taken root away.
#
# drop-root.sh installs the rootless extras while root is still there. This
# script starts dockerd-rootless.sh as the runner user, waits for its socket to
# answer, and exports DOCKER_HOST to the later steps through $GITHUB_ENV. The
# session gets `docker run` and `docker build`, with no root and no rootful
# socket: the daemon and its containers run in a user namespace that
# /usr/bin/rootlesskit creates, and the #163 probe found no route from it to
# root or to the runner worker's memory (docs/agents/actions-behaviour.md,
# "Rootless Docker after root is dropped").
#
# It never fails the job. When the extras are missing or the daemon doesn't
# answer in time, it warns, stops the daemon, leaves DOCKER_HOST unset, and the
# session runs without Docker.
#
# Environment:
#   ROOTLESS_DOCKER_WAIT  seconds to wait for the daemon to answer (default 60),
#                         a deadline that includes each `docker info` try
#   RUNNER_TEMP           directory for the daemon log, rootless-docker.log
#                         (default /tmp)
#   GITHUB_ENV            DOCKER_HOST=unix:///run/user/<uid>/docker.sock is
#                         appended here once the daemon answers
#
# Output: none; later steps read DOCKER_HOST from the environment.
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

wait_s="${ROOTLESS_DOCKER_WAIT:-60}"
# The runner user's systemd runtime directory, which the image creates.
XDG_RUNTIME_DIR="/run/user/$(id -u)"
export XDG_RUNTIME_DIR
host="unix://$XDG_RUNTIME_DIR/docker.sock"
log_file="${RUNNER_TEMP:-/tmp}/rootless-docker.log"

no_docker() {
  warn "Sessions will run without Docker: $*"
  exit 0
}

[[ -x /usr/bin/rootlesskit ]] || no_docker "/usr/bin/rootlesskit is missing (drop-root.sh installs it)"
command -v dockerd-rootless.sh >/dev/null || no_docker "dockerd-rootless.sh is not on PATH (drop-root.sh installs it)"
[[ -d "$XDG_RUNTIME_DIR" && -w "$XDG_RUNTIME_DIR" ]] || no_docker "$XDG_RUNTIME_DIR is not a writable directory"

# /usr/bin first, so dockerd-rootless.sh runs /usr/bin/rootlesskit: the image's
# AppArmor profile lets only that path create user namespaces. slirp4netns
# networking and the systemd cgroup driver are what the #163 probe ran.
PATH="/usr/bin:$PATH" DOCKERD_ROOTLESS_ROOTLESSKIT_NET=slirp4netns \
  nohup setsid dockerd-rootless.sh --exec-opt native.cgroupdriver=systemd \
  >"$log_file" 2>&1 </dev/null &
pid=$!

# A deadline, not a try count: a `docker info` that hangs on a socket that
# accepts but doesn't answer uses up the wait too.
start=$SECONDS
deadline=$((start + wait_s))
while ((SECONDS < deadline)); do
  left=$((deadline - SECONDS))
  if DOCKER_HOST="$host" timeout "$((left < 5 ? left : 5))" docker info >/dev/null 2>&1; then
    if [[ -n "${GITHUB_ENV:-}" ]]; then
      printf 'DOCKER_HOST=%s\n' "$host" >>"$GITHUB_ENV"
    fi
    log "Rootless Docker is up after $((SECONDS - start))s: DOCKER_HOST=$host (log: $log_file)."
    exit 0
  fi
  kill -0 "$pid" 2>/dev/null || break
  sleep 1
done

if kill -0 "$pid" 2>/dev/null; then
  reason="rootless dockerd did not answer within ${wait_s}s"
else
  reason="rootless dockerd exited after $((SECONDS - start))s"
fi
kill -- "-$pid" 2>/dev/null || kill "$pid" 2>/dev/null || true
if [[ -s "$log_file" ]]; then
  log "Last lines of $log_file:"
  tail -n 20 "$log_file" >&2
fi
no_docker "$reason"
