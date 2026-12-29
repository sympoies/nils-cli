"""Offline contract tests. The installed provider runs only in the disposable guest."""

import concurrent.futures
import contextlib
import errno
import io
import json
import os
from pathlib import Path
import runpy
import ssl
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from urllib.error import HTTPError
from urllib.request import Request, build_opener, ProxyHandler

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import claude_auth_inference as api
import claude_auth_runtime as runtime
import claude_auth_sandbox as sandbox


class Broker(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        (self.root / "projects").mkdir(mode=0o700)
        (self.root / "work").mkdir()
        (self.root / ".synthetic-broker").touch()
        self.call("stage")
        self.call("publish")

    def call(self, verb, n=1, account="alpha", ok=True):
        command = [sys.executable, "-IB", str(HERE / "auth-publication/broker.py"),
                   "--root", str(self.root), "--live", verb, "--account", account]
        if verb in ("stage", "publish"):
            command.extend(["--generation", str(n)])
        result = subprocess.run(command, timeout=5, capture_output=True,
                                env={"HOME": str(self.root), "PATH": "/usr/bin:/bin"})
        if not ok:
            self.assertNotEqual(result.returncode, 0)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_shared_history_separate_settings_and_verified_newer_store(self):
        self.call("stage", account="beta")
        self.call("publish", account="beta")
        paths = []
        for name in ("alpha", "beta"):
            history = self.call("history-root", account=name)
            self.assertEqual(history["history_scope"], "shared")
            path = Path(history["config_dir"])
            self.assertEqual((path / "projects").resolve(), self.root / "projects")
            paths.append(path)
        self.assertNotEqual(*paths)
        self.call("stage", 2)
        settings = paths[0] / "settings.json"
        settings.write_text("{}")
        self.call("publish", 2, ok=False)
        self.assertEqual(self.call("credential-state")["state"]["publication"]["status"], "publishing")

    def test_unenrolled_home_and_symlinked_store_are_refused(self):
        (self.root / ".synthetic-broker").unlink()
        self.call("stage", 2, ok=False)
        (self.root / ".synthetic-broker").touch()
        path = self.root / "alpha/settings.json"
        path.rename(self.root / "sentinel")
        path.symlink_to(self.root / "sentinel")
        self.call("stage", 2, ok=False)
        self.assertTrue(path.is_symlink())

    def test_concurrent_receipts_never_mix_versions(self):
        self.call("stage", 2)
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            reads = [pool.submit(self.call, "credential-state") for _ in range(3)]
            self.call("publish", 2)
        for data in [r.result() for r in reads] + [self.call("credential-state")]:
            p = data["state"]["publication"]
            completed = p["status"] == "published"
            self.assertEqual(p["last_published"]["version"]["generation"], "2" if completed else "1")
            self.assertEqual(p["last_published"]["snapshot_id"] == p["snapshot_id"], completed)
        self.assertTrue(completed)


class Acceptance(unittest.TestCase):
    def test_listener_requires_modern_server_tls(self):
        context = runtime.server_context()
        self.assertEqual(context.protocol, ssl.PROTOCOL_TLS_SERVER)
        self.assertGreaterEqual(context.minimum_version, ssl.TLSVersion.TLSv1_2)

    def test_rejection_is_scoped_to_one_published_marker(self):
        with api.Listener(("127.0.0.1", 0)) as server:
            server.start()
            def message(name, n=1):
                req = Request(f"http://127.0.0.1:{server.server_port}/v1/messages", b'{"messages":[]}',
                              {"Authorization": "Bearer " + api.marker(name, n)})
                with build_opener(ProxyHandler({})).open(req, timeout=3) as r:
                    self.assertIn(api.REPLY.encode(), r.read())
            message("alpha")
            server.reject = ("alpha", 1)
            with self.assertRaises(HTTPError) as caught:
                message("alpha")
            self.assertEqual(caught.exception.code, 401)
            with caught.exception as error:
                self.assertEqual(json.load(error)["error"]["type"], "authentication_error")
            message("beta")
            message("alpha", 2)
            with self.assertRaises(HTTPError) as invalid:
                message("other")
            invalid.exception.close()

    def test_quarantine_requires_current_hook_and_no_input(self):
        incident = dict(status="auth_failed", source="claude_stop_failure", runtime_incarnation="one")
        row = dict(session_incarnation="one", auth_incident=incident)
        self.assertTrue(runtime.quarantined(row))
        for change in ({"source": "other"}, {"runtime_incarnation": "old"}, {"status": "released"}):
            self.assertFalse(runtime.quarantined(dict(row, auth_incident=incident | change)))
        self.assertFalse(runtime.quarantined({"session_incarnation": "one"}))
        for details in ({}, {"pasted": True, "submitted": False}, {"pasted": False, "submitted": True}):
            with self.assertRaises(runtime.Refused):
                runtime.check_refusal(409, {"code": "auth-quarantined", "details": details})

    def test_release_never_edits_the_composer_or_accepts_a_deferred_restart(self):
        row = dict(session_incarnation="one", auth_incident=dict(
            status="auth_failed", runtime_incarnation="one", source="claude_stop_failure",
            same_account_recovery={"state": "blocked"}))
        server = mock.Mock(rejections=1)
        with mock.patch.object(runtime, "view", return_value=row), \
                mock.patch.object(runtime, "prompt", return_value={"submitted": True}), \
                mock.patch.object(runtime, "prove_admission") as refusal, \
                mock.patch.object(runtime, "publish") as publish, \
                mock.patch.object(runtime.control, "run_cli") as send, \
                mock.patch.object(runtime, "mutate") as switch, \
                contextlib.redirect_stdout(io.StringIO()):
            switch.return_value = {"auth_recheck": {"state": "restart_deferred", "restart_performed": False}}
            with self.assertRaisesRegex(runtime.Refused, "reverify"):
                runtime.recovery(server, row, False)
            send.assert_not_called()
            self.assertEqual(refusal.call_args_list, [mock.call(row, "Blocked"), mock.call(row, "Pending")])
            self.assertEqual(publish.call_args_list, [mock.call("stage", "alpha", 2),
                                                      mock.call("publish", "alpha", 2)])
            switch.assert_called_once_with("/account", "one", {"account": "alpha"}, 200)

    def test_release_failure_reports_unrun_followup_and_still_fails(self):
        error = {"code": "claude-account-recheck-refused", "details": {
            "state": "restart_deferred", "blocking_reason": "composer_not_empty"}}
        response = io.BytesIO(json.dumps({"error": error}).encode())
        response.status = 422
        with mock.patch.object(runtime, "urlopen", return_value=response), \
                contextlib.redirect_stdout(io.StringIO()) as output:
            with self.assertRaisesRegex(runtime.Refused, error["code"]):
                runtime.mutate("/account", "one", {"account": "alpha"})
        self.assertIn("FAIL release https://github.com/sympoies/nils-cli/issues/5505", output.getvalue())
        self.assertIn("UNRUN release-continuity renewed-admission fresh-answer", output.getvalue())

    def test_busy_and_fresh_need_their_own_recorded_answer(self):
        def user(text):
            return {"type": "user", "message": {"content": text}}
        reply = {"type": "assistant", "message": {"content": [{"type": "text", "text": api.REPLY}]}}
        turns = [user(api.SEED), reply, user(api.BUSY), reply, user(api.FRESH), reply]
        required = [api.SEED, api.BUSY, api.FRESH]
        self.assertTrue(runtime.answered(turns, required))
        for i in (1, 3, 5):
            self.assertFalse(runtime.answered(turns[:i] + turns[i + 1:], required))
        self.assertFalse(runtime.answered(turns + turns[-2:], required))

    def test_busy_barrier_keeps_the_request_open_until_released(self):
        with api.Listener(("127.0.0.1", 0)) as server:
            server.hold = True
            server.start()
            request = Request(f"http://127.0.0.1:{server.server_port}/v1/messages",
                              json.dumps({"messages": [api.BUSY]}).encode(),
                              {"Authorization": "Bearer " + api.marker("alpha", 1)})
            with concurrent.futures.ThreadPoolExecutor(1) as pool:
                result = pool.submit(build_opener(ProxyHandler({})).open, request, timeout=5)
                try:
                    self.assertTrue(server.held.wait(2))
                    self.assertFalse(result.done())
                finally:
                    server.release.set()
                with result.result() as response:
                    self.assertIn(api.REPLY.encode(), response.read())

    def test_no_provider_launch_on_unsupported_guest_or_version(self):
        with tempfile.TemporaryDirectory() as directory:
            for tool in sandbox.TOOLS:
                (Path(directory) / tool).touch()
            with mock.patch.object(sandbox, "BIN", Path(directory)), \
                    mock.patch.object(sys, "platform", "linux"), \
                    mock.patch.object(os, "getuid", return_value=1000), \
                    mock.patch.object(sandbox, "canonical", return_value=True), \
                    mock.patch.object(sandbox, "offline", return_value=False), \
                    mock.patch.object(sandbox, "run") as run, \
                    contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertTrue(sandbox.GATE.is_file())
                self.assertEqual(sandbox.setup(), 2)
                self.assertEqual(output.getvalue(), "UNRUN guest-network\n")
                run.assert_not_called()
        with mock.patch.object(runtime, "run", return_value="agent-session 0.0.1"):
            with self.assertRaisesRegex(runtime.Refused, "version"):
                runtime.versions()

    def test_cli_reports_cleanup_failure_if_the_directory_cannot_be_removed(self):
        @contextlib.contextmanager
        def busy_tree(**kwargs):
            yield root
            raise OSError(errno.ENOTEMPTY, "directory not empty")

        cli = str(HERE / "claude-auth-acceptance.py")
        with tempfile.TemporaryDirectory() as root, \
                mock.patch.object(sys, "argv", [cli, "setup"]), \
                mock.patch.object(sandbox, "setup", sandbox.supervise), \
                mock.patch.object(sandbox, "run", return_value=0), \
                mock.patch.object(tempfile, "TemporaryDirectory", busy_tree), \
                contextlib.redirect_stdout(io.StringIO()) as output, \
                self.assertRaises(SystemExit) as result:
            runpy.run_path(cli, run_name="__main__")
        self.assertEqual(result.exception.code, 1)
        self.assertEqual(output.getvalue(), "FAIL cleanup\n")

    def test_partial_start_timeout_consumer_error_and_interrupt_reclaim_owned_root(self):
        with tempfile.TemporaryDirectory() as outer:
            sentinel = Path(outer) / "sentinel"
            sentinel.write_text("unchanged")
            for event in (2, subprocess.TimeoutExpired("gate", 1), 1, KeyboardInterrupt()):
                roots = []
                def fail(root, consumer):
                    roots.append(root)
                    (root / "home").mkdir()
                    (root / "home/temporary").touch()
                    if isinstance(event, BaseException):
                        raise event
                    return event

                with mock.patch.object(sandbox, "run", side_effect=fail):
                    with contextlib.redirect_stdout(io.StringIO()):
                        self.assertNotEqual(sandbox.supervise(None), 0)
                self.assertFalse(roots[0].exists())
                self.assertTrue(sandbox.clean(roots[0]))
                self.assertEqual(sentinel.read_text(), "unchanged")

    def test_interrupted_gate_is_reaped_before_private_socket_is_removed(self):
        launch = subprocess.Popen
        owned = []

        def start_gate(command, **kw):
            root = kw["cwd"]
            script = """import socket, time
from pathlib import Path
Path("home/tmux").mkdir()
with socket.socket(socket.AF_UNIX) as listener:
    listener.bind("home/tmux/private.sock")
    listener.listen()
    print("ready", flush=True)
    time.sleep(10)
"""
            proc = launch([sys.executable, "-IB", "-c", script], stdout=subprocess.PIPE, **kw)
            owned.append((proc, root))
            original = proc.wait

            def interrupt(timeout):
                if proc.stdout and not proc.stdout.closed:
                    self.assertEqual(proc.stdout.readline(), b"ready\n")
                    proc.stdout.close()
                    self.assertFalse(sandbox.clean(root))
                    raise KeyboardInterrupt
                return original(timeout=timeout)

            proc.wait = interrupt
            return proc

        try:
            with mock.patch.object(subprocess, "Popen", side_effect=start_gate), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(sandbox.supervise(None), 1)
            proc, root = owned[0]
            self.assertIsNotNone(proc.returncode)
            self.assertFalse(root.exists())
        finally:
            for proc, _ in owned:
                if proc.poll() is None:
                    proc.kill()
                    subprocess.Popen.wait(proc)

    def test_gate_environment_is_an_allowlist(self):
        with tempfile.TemporaryDirectory() as path:
            env = sandbox.environment(Path(path))
            self.assertEqual(env["HOME"], path)
            self.assertFalse({"TMUX", "ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR", "OPENAI_API_KEY",
                              "HTTP_PROXY", "AGENT_SESSION_ID"} & env.keys())
            self.assertNotEqual(env["HOME"], os.environ.get("HOME"))

    def test_nested_mount_and_missing_containment_refused(self):
        mount = "5 1 0:2 / /sys/fs/cgroup rw - cgroup2 none rw"
        self.assertTrue(sandbox.canonical(mount))
        for other in ("", mount + "\n" + mount, mount + "\n6 5 0:2 /a /sys/fs/cgroup/a rw - cgroup2 none rw"):
            self.assertFalse(sandbox.canonical(other))


if __name__ == "__main__":
    unittest.main()
