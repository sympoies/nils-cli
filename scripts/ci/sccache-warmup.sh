#!/usr/bin/env bash
# Start or reuse sccache without passing the caller's potentially long TMPDIR
# to its startup notification socket. The server retains this directory.
set -euo pipefail

if ! command -v sccache >/dev/null 2>&1; then
  exit 0
fi

socket_tmp="/tmp/nils-cli-sccache-$UID"
if [[ "${SCCACHE_SERVER_UDS:-$socket_tmp/server.sock}" == "$socket_tmp/server.sock" ]]; then
  if [[ -L "$socket_tmp" ]]; then
    echo "error: sccache temporary directory is a symlink: $socket_tmp" >&2
    exit 1
  fi
  (umask 077 && mkdir -p "$socket_tmp")
  if [[ ! -d "$socket_tmp" || ! -O "$socket_tmp" || -L "$socket_tmp" ]]; then
    echo "error: sccache temporary directory is not privately owned: $socket_tmp" >&2
    exit 1
  fi
  chmod 700 "$socket_tmp"
else
  # A private socket must not create or change the shared directory.
  socket_tmp=/tmp
fi
export SCCACHE_SERVER_UDS="${SCCACHE_SERVER_UDS:-$socket_tmp/server.sock}"
if python3 - "$SCCACHE_SERVER_UDS" <<'PY'
import socket
import sys

try:
    with socket.socket(socket.AF_UNIX) as client:
        client.connect(sys.argv[1])
except OSError:
    sys.exit(1)
PY
then
  exit 0
fi
# A workspace test run can be idle longer than sccache's default 10 minutes.
server=(/usr/bin/env -i "HOME=$HOME" "PATH=$PATH" "TMPDIR=$socket_tmp"
        "SCCACHE_SERVER_UDS=$SCCACHE_SERVER_UDS" SCCACHE_IDLE_TIMEOUT=0)
for key in SCCACHE_DIR SCCACHE_CACHE_SIZE XDG_CACHE_HOME XDG_CONFIG_HOME RUSTUP_HOME CARGO_HOME; do
  if [[ -n "${!key:-}" ]]; then
    server+=("$key=${!key}")
  fi
done
server+=(sccache --start-server)

# A service starts under the user manager, outside the caller's tmux tree
# and gate scope. Type=forking waits for the startup client to report success.
runtime_dir="${XDG_RUNTIME_DIR:-/run/user/$UID}"
if [[ "$OSTYPE" == linux* && -S "$runtime_dir/systemd/private" ]]; then
  # Escape literal dollars in ExecStart arguments before systemd expands them.
  XDG_RUNTIME_DIR="$runtime_dir" /usr/bin/systemd-run --user --quiet --collect --property=Type=forking -- "${server[@]//\$/\$\$}"
else
  "${server[@]}" >/dev/null
fi
