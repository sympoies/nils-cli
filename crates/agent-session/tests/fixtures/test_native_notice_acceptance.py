"""Contract checks for the installed native notice acceptance profile."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


FIXTURE_DIR = Path(__file__).resolve().parent
if str(FIXTURE_DIR) not in sys.path:
    # Isolated interpreter runs (-I) do not add the script directory.
    sys.path.insert(0, str(FIXTURE_DIR))

import native_notice_runtime as runtime


PROFILE = Path(__file__).with_name("native-notice-acceptance.py")
HARNESS_TRANSPORTS = {"claude": "claude_mod", "codex": "codex_app_server"}
BINARIES = ("AGENT_SESSION_BIN", "CLAUDE_BIN", "CODEX_BIN")


class NativeNoticeAcceptance(unittest.TestCase):
    def invoke(self, *args, expected_exit=0):
        self.assertTrue(PROFILE.is_file(), "installed native notice profile is missing")
        run = subprocess.run(
            [sys.executable, "-I", str(PROFILE), *args],
            capture_output=True, text=True, timeout=250, check=False,
        )
        self.assertEqual(run.returncode, expected_exit, run.stdout + run.stderr)
        self.assertEqual(run.stderr, "")
        return json.loads(run.stdout)

    def test_plain_claude_launch_and_hook_setup_share_default_home(self):
        with tempfile.TemporaryDirectory() as directory, \
                mock.patch.object(runtime, "ROOT", Path(directory)), \
                mock.patch.dict(os.environ, {}, clear=True):
            runtime.configure()
            home = Path(os.environ["HOME"])
            self.assertEqual(home, Path(directory) / "home")
            self.assertNotIn("CLAUDE_CONFIG_DIR", os.environ)

    def test_worker_drops_inherited_tmux_before_launch(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as directory, \
                mock.patch.object(runtime, "ROOT", Path(directory)), \
                mock.patch.dict(os.environ, {"TMUX": f"{directory}/other.sock,1,0"}, clear=True):
            runtime.configure()
            self.assertNotIn("TMUX", os.environ)
            self.assertNotIn("TMUX_TMPDIR", os.environ)
            # Record the actual daemon wrapper's argv without a live provider.
            fake = Path(directory) / "tmux-client" / "tmux"
            fake.parent.mkdir()
            fake.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
            fake.chmod(0o700)
            argv = subprocess.check_output(
                [os.environ["AGENT_SESSION_TMUX_BIN"], "list-sessions"],
                env={**os.environ, "PATH": str(fake.parent)}, text=True, timeout=5,
            )
            self.assertEqual(argv.splitlines(), [
                "-S", str(Path(directory) / "tmux/notice.sock"), "-f", "/dev/null", "list-sessions",
            ])

    def test_dry_run_reports_bounded_plan(self):
        plan = self.invoke("--dry-run")
        self.assertEqual(plan["status"], "DRY_RUN")
        self.assertEqual(plan["resources"], {
            "state_roots": 1, "provider_homes": 2, "tmux_servers": 1,
            "serve_daemons": 1, "inference_servers": 1, "sessions": 2,
            "native_notices": 2, "typed_lookalikes": 2,
        })
        self.assertEqual(plan["created"], 0)

    def installed_args(self):
        if not all(os.environ.get(key) for key in BINARIES):
            self.skipTest("set AGENT_SESSION_BIN, CLAUDE_BIN, and CODEX_BIN to run installed acceptance")
        return [
            "--agent-session", os.environ["AGENT_SESSION_BIN"],
            "--claude", os.environ["CLAUDE_BIN"],
            "--codex", os.environ["CODEX_BIN"],
        ]

    def test_installed_native_delivery_and_cleanup(self):
        result = self.invoke("--enable-writers", *self.installed_args())
        self.assertEqual(result["status"], "PASS")
        self.assertEqual(set(result["harnesses"]), set(HARNESS_TRANSPORTS))
        for agent, transport in HARNESS_TRANSPORTS.items():
            with self.subTest(agent=agent):
                self.assertEqual(result["harnesses"][agent], {
                    "status": "PASS",
                    "transport": transport,
                    "notice": {"count": 1, "role": "notice", "row_class": "notice"},
                    "lookalike": {"count": 1, "role": "user", "row_class": None},
                })
        self.assertEqual(result["cleanup"], {
            "deleted_sessions": 2, "remaining_sessions": 0, "tmux_server_absent": True,
        })

    def test_gate_off_refuses_without_creating_sessions(self):
        result = self.invoke(*self.installed_args(), expected_exit=2)
        self.assertEqual(result["status"], "UNRUN")
        self.assertEqual(result["harnesses"], {
            agent: {"status": "UNRUN", "code": "notice-writers-disabled"}
            for agent in HARNESS_TRANSPORTS
        })
        self.assertEqual(result["created"], 0)


    def test_unsupported_pin_refuses_without_creating_sessions(self):
        args = self.installed_args()
        args[args.index("--codex") + 1] = os.environ["CLAUDE_BIN"]
        result = self.invoke("--enable-writers", *args, expected_exit=2)
        self.assertEqual(result["status"], "UNRUN")
        self.assertEqual(result["harnesses"], {
            agent: {"status": "UNRUN", "code": "fixture-version-unsupported"}
            for agent in HARNESS_TRANSPORTS
        })
        self.assertEqual(result["created"], 0)


class FakeClock:
    """Monotonic clock that only advances while the fixture polls."""

    def __init__(self):
        self.now = 0.0

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


class ControlStub:
    """Session view and history rows for one fixture harness."""

    def __init__(self, clock, settle_at):
        self.clock = clock
        self.settle_at = settle_at
        self.noticed = False
        self.lookalike_sent = False

    def settled(self):
        return (
            self.noticed
            and self.settle_at is not None
            and self.clock.now >= self.settle_at
        )

    def rows(self):
        rows = [{"text": runtime.SEED, "role": "user"}]
        if self.noticed:
            rows.append({"text": runtime.NOTICE, "role": "notice", "row_class": "notice"})
            if self.settled():
                rows.append({"text": runtime.inference.REPLY, "role": "assistant"})
        if self.lookalike_sent:
            rows.append({"text": runtime.LOOKALIKE, "role": "user"})
        return rows

    def request(self, path, body=None, timeout=3):
        if path == "/sessions":
            phase = "waiting" if not self.noticed or self.settled() else "working"
            return {"sessions": [{
                "id": "claude-fixture",
                "turn_state": {"phase": phase},
                "provider_resume": {"session_id": "provider-1"},
                "session_incarnation": "incarnation-1",
            }]}
        if path.startswith("/history/sessions/"):
            return {"messages": self.rows(), "next_cursor": None}
        if path.startswith("/history/sessions?"):
            return {"sessions": [{"provider_session_id": "provider-1", "id": "history-1"}]}
        raise AssertionError(f"unexpected control path: {path}")


def drive_exercise(settle_at):
    """Run the Claude harness on a fake clock against stubbed control and CLI.

    Returns ``(result, clock, refusal)``: ``result`` is the harness report or
    ``None`` when the run was refused, and ``refusal`` is the refusal code.
    """
    clock = FakeClock()
    stub = ControlStub(clock, settle_at)

    def run_cli(*args, text=None):
        if args[0] == "notice":
            stub.noticed = True
            return {"native": {"transport": "claude_mod"}, "submission": {"enter_presses": 0}}
        if args[0] == "send":
            stub.lookalike_sent = True
            return {}
        raise AssertionError(f"unexpected CLI invocation: {args}")

    with mock.patch.object(runtime, "time", clock), \
            mock.patch.object(runtime, "request", stub.request), \
            mock.patch.object(runtime, "run_cli", run_cli):
        try:
            return runtime.exercise("claude"), clock, None
        except runtime.Refused as err:
            return None, clock, err.code


class NativeNoticeSettleWait(unittest.TestCase):
    """The post-notice settle wait is signal-driven with a generous backstop."""

    def test_slow_real_provider_settle_still_passes(self):
        # Acceptance hosts measured real-CLI settles at 14.4-14.7 s on a
        # loaded host against the old fixed 12 s bound (#4426).
        result, _, refusal = drive_exercise(settle_at=14.7)
        self.assertIsNone(refusal, f"settle wait refused the 14.7 s signal: {refusal}")
        self.assertEqual(result["status"], "PASS")
        self.assertEqual(result["transport"], "claude_mod")
        self.assertEqual(result["notice"], {"count": 1, "role": "notice", "row_class": "notice"})
        self.assertEqual(result["lookalike"], {"count": 1, "role": "user", "row_class": None})

    def test_forced_non_settle_fails_with_a_clear_refusal(self):
        result, _, refusal = drive_exercise(settle_at=None)
        self.assertIsNone(result)
        self.assertEqual(refusal, "provider-settle-timeout")

    def test_settle_wait_returns_when_the_signal_arrives(self):
        # Event-driven: the wait returns on the observed signal, not after
        # consuming the outer bound.
        result, clock, refusal = drive_exercise(settle_at=1.0)
        self.assertIsNone(refusal)
        self.assertEqual(result["status"], "PASS")
        self.assertLess(clock.now, 10)


if __name__ == "__main__":
    unittest.main()
