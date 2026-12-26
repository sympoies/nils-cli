"""Live regression checks. All actual tmux calls use disposable absolute sockets."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tmux_probe import TmuxProbe


@unittest.skipUnless(shutil.which("tmux"), "live probe requires tmux")
class ProbeTests(unittest.TestCase):
    def test_inherited_server_survives_probe_cleanup(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as root:
            socket = str(Path(root) / "sentinel.sock")
            env = os.environ.copy()
            env.pop("TMUX", None)
            env.pop("TMUX_TMPDIR", None)
            env.pop("TMUX_PANE", None)

            def sentinel(*args):
                return subprocess.check_output(
                    ["tmux", "-S", socket, "-f", "/dev/null", *args],
                    env=env, text=True, timeout=5,
                ).strip()

            sentinel("new-session", "-d", "-s", "one", "sleep 60")
            try:
                sentinel("new-session", "-d", "-s", "two", "sleep 60")
                identity = ("list-sessions", "-F", "#{pid} #{session_id} #{session_name}")
                before = sentinel(*identity)
                self.assertEqual(len(before.splitlines()), 2)
                inherited = f"{socket},{before.split()[0]},0"
                with patch.dict(os.environ, TMUX=inherited, TMUX_TMPDIR=root):
                    with TmuxProbe() as probe:
                        probe.run(["new-session", "-d", "sleep 60"])
                        target = probe.socket
                        self.assertTrue(target.is_absolute())
                        self.assertNotEqual(target, Path(socket))
                        self.assertEqual(target.parent.stat().st_mode & 0o777, 0o700)
                        pid = probe.run(["display-message", "-p", "#{pid}"]).strip()
                        self.assertNotEqual(pid, before.split()[0])
                        environment = probe.run(["show-environment", "-g"])
                        keys = {line.split("=", 1)[0] for line in environment.splitlines()}
                        self.assertTrue(keys.isdisjoint({"TMUX", "TMUX_TMPDIR"}))
                        with self.assertRaises(PermissionError):
                            probe.close(socket)
                    self.assertEqual(os.environ["TMUX"], inherited)
                    self.assertFalse(target.parent.exists())
                    with self.assertRaises(KeyboardInterrupt):
                        with TmuxProbe() as interrupted:
                            interrupted.run(["new-session", "-d", "sleep 60"])
                            raise KeyboardInterrupt
                    self.assertFalse(interrupted.socket.parent.exists())
                self.assertEqual(sentinel(*identity), before)
            finally:
                sentinel("kill-server")

    def test_cleanup_rejects_unowned_targets_and_socket_replacement(self):
        with TmuxProbe() as first, TmuxProbe() as second:
            socket = first.socket
            for target in ("", None, "default", f"/tmp/tmux-{os.getuid()}/default", second.socket):
                with self.subTest(target=target), self.assertRaises(PermissionError):
                    first.close(target)
            for option in ("-S", "-Ldefault"):
                with self.subTest(option=option), self.assertRaises(ValueError):
                    first.run([option, str(second.socket), "list-sessions"])

            original = socket.with_suffix(".original")
            socket.rename(original)
            try:
                socket.symlink_to(second.socket)
                with self.assertRaises(PermissionError):
                    first.close(socket)
                socket.unlink()
                socket.touch()
                with self.assertRaises(PermissionError):
                    first.close(socket)
            finally:
                original.replace(socket)
            first.close(socket)
            first.close(socket)
            self.assertFalse(socket.parent.exists())
            with self.assertRaises(PermissionError):
                first.run(["list-sessions"])
            second.run(["new-session", "-d", "sleep 60"])

    def test_interruption_before_socket_identity_reaps_probe(self):
        probe = TmuxProbe()
        is_socket = Path.is_socket
        interrupted = False

        def interrupt_at_bind(path):
            nonlocal interrupted
            ready = is_socket(path)
            if ready and not interrupted:
                interrupted = True
                raise KeyboardInterrupt
            return ready

        with patch.object(Path, "is_socket", interrupt_at_bind):
            with self.assertRaises(KeyboardInterrupt):
                with probe:
                    self.fail("startup should have been interrupted")
        self.assertFalse(probe.socket.parent.exists())

    def test_second_interrupt_during_recovery_reaps_the_child(self):
        probe = TmuxProbe()
        is_socket = Path.is_socket
        observations = []

        def interrupt_twice(path):
            ready = is_socket(path)
            if ready and len(observations) < 2:
                observations.append((probe._server, path.lstat()))
                raise KeyboardInterrupt
            return ready

        with patch.object(Path, "is_socket", interrupt_twice):
            with self.assertRaises(KeyboardInterrupt):
                with probe:
                    self.fail("startup should have been interrupted")
        self.assertEqual(len(observations), 2)
        child, identity = observations[0]
        self.assertIsNotNone(child.poll(), "interruption left the probe server running")
        # Ownership verification was interrupted twice. The probe must leave
        # an unverified pathname alone. The fixture saw the original inode.
        if probe.socket.exists():
            self.assertTrue(os.path.samestat(identity, probe.socket.lstat()))
            probe.socket.unlink()
            probe.socket.parent.rmdir()

    def test_failed_command_reaps_probe(self):
        with self.assertRaises(subprocess.CalledProcessError):
            with TmuxProbe() as probe:
                socket = probe.socket
                probe.run(["has-session", "-t", "=missing"])
        self.assertFalse(socket.parent.exists())

    def test_command_line_uses_one_disposable_server_for_a_sequence(self):
        result = subprocess.check_output(
            [sys.executable, "-I", str(Path(__file__).with_name("tmux_probe.py")),
             "new-session", "-d", ";", "list-sessions", "-F", "#{socket_path}"],
            text=True, timeout=15,
        )
        socket = Path(result.strip())
        self.assertTrue(socket.is_absolute())
        self.assertFalse(socket.parent.exists())


if __name__ == "__main__":
    unittest.main()
