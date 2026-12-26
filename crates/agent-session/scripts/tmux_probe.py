"""Run a tmux command on a disposable server owned by this process."""
import argparse
from contextlib import suppress
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import tempfile
import time


class TmuxProbe:
    """One foreground server per context. Never reconnect to a socket to stop it."""

    @property
    def socket(self):
        return self._directory / "tmux.sock"

    def __enter__(self):
        if getattr(self, "_server", None) is not None:
            raise RuntimeError("probe already running")
        # Keep the absolute socket short even when TMPDIR is a long build path.
        self._directory = Path(tempfile.mkdtemp(prefix="probe-", dir="/tmp"))
        self._env = os.environ.copy()
        self._env.pop("TMUX", None)
        self._env.pop("TMUX_TMPDIR", None)
        self._env.pop("TMUX_PANE", None)
        self._command = ["tmux", "-S", str(self.socket), "-f", "/dev/null"]
        self._server = None
        self._identity = None
        try:
            # -D keeps the server as our child, even with no sessions.
            self._server = subprocess.Popen(
                [*self._command, "-D"], env=self._env, start_new_session=True,
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
            )
            self._identity = self._identify_socket()
            return self
        except BaseException as error:
            # A signal can arrive after bind but before we saved the inode.
            # Finish the read-only ownership check before reaping the child.
            try:
                if self._server is not None and isinstance(error, (KeyboardInterrupt, SystemExit)):
                    with suppress(OSError, RuntimeError, subprocess.SubprocessError):
                        self._identity = self._identify_socket()
            finally:
                # A second signal can interrupt recovery. Always reap our child.
                self._cleanup()
            raise

    def _identify_socket(self):
        deadline = time.monotonic() + 5
        while not self.socket.is_socket():
            if self._server.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("private tmux server failed to start")
            time.sleep(0.01)
        identity = self.socket.lstat()
        if not stat.S_ISSOCK(identity.st_mode) or self._server.poll() is not None:
            raise PermissionError("private tmux socket changed during startup")
        pid = self._client(["display-message", "-p", "#{pid}"]).strip()
        if pid != str(self._server.pid):
            raise PermissionError("unexpected tmux server identity")
        return identity

    def _check(self, socket):
        if not socket or os.fspath(socket) != str(self.socket):
            raise PermissionError("expected this probe's private socket")
        if self._server is None or self._server.poll() is not None or not self._owns_socket():
            raise PermissionError("private tmux server or socket changed")

    def _owns_socket(self):
        try:
            return self._identity is not None and os.path.samestat(
                self.socket.lstat(), self._identity,
            )
        except FileNotFoundError:
            return False

    def run(self, args):
        """Run a tmux subcommand, returning stdout. Never accept global options."""
        if not args or not args[0] or args[0].startswith("-"):
            raise ValueError("expected a tmux subcommand without global options")
        self._check(self.socket)
        return self._client(args)

    def _client(self, args):
        return subprocess.check_output(
            [*self._command, "-N", *args], env=self._env, text=True, timeout=10,
        )

    def close(self, socket):
        """Refuse caller-supplied cleanup targets outside this live probe."""
        if self._server is None and socket == self.socket:
            return
        self._check(socket)
        self._cleanup()

    def _cleanup(self):
        # Signal only the unreaped child. A replacement at the same pathname
        # can never receive a shutdown request.
        if self._server is not None:
            self._server.terminate()
            try:
                self._server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self._server.kill()
                self._server.wait(timeout=5)
            self._server = None
        if self._owns_socket():
            self.socket.unlink()
        # Never remove a replacement or recursively delete foreign contents.
        if not self.socket.exists():
            self._directory.rmdir()

    def __exit__(self, *exc):
        if self._server is not None:
            self._cleanup()


def interrupted(signum, _frame):
    # Unwind the context on termination as well as on KeyboardInterrupt.
    raise SystemExit(128 + signum)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, epilog="Example: tmux_probe.py new-session -d ';' list-sessions",
    )
    parser.add_argument("command", nargs=argparse.REMAINDER, help="tmux subcommand and arguments")
    args = parser.parse_args()
    if not args.command or args.command[0].startswith("-"):
        parser.error("supply a tmux subcommand without global options")
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGHUP, interrupted)
    try:
        with TmuxProbe() as probe:
            sys.stdout.write(probe.run(args.command))
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        print(f"tmux probe failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
