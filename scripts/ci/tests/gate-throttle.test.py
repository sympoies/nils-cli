#!/usr/bin/env python3
"""Sustained memory.high throttling stops a gate build; fake cgroup files, no systemd."""
import contextlib
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location('gate_resources', ROOT / 'scripts/ci/gate-resources.py')
resources = importlib.util.module_from_spec(spec)
spec.loader.exec_module(resources)


def process_running(pid):
    result = subprocess.run(['ps', '-o', 'stat=', '-p', str(pid)],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    return result.returncode == 0 and any(
        line.strip() and not line.strip().startswith('Z') for line in result.stdout.splitlines())


# Captured before tests replace the monitor's poll_pause seam; the real sleep
# stays available to the subprocess wait polling that must not be interrupted.
REAL_SLEEP = time.sleep

# A workload that the watchdog must stop runs this long if it is not stopped.
# It only bounds a failing test: a passing one ends when the watchdog decides.
STOP_LIMIT_SECONDS = 60
NOT_STOPPED = f'the watchdog did not stop the workload within {STOP_LIMIT_SECONDS} s'


class FakeGateCgroups:
    """Temporary cgroup files whose scope-level counters advance before each sample.

    The watchdog restarts its streak when one sample shows no new high event.
    Counters that advance on their own thread miss samples on a busy host, so
    the watchdog's own pause advances them instead (see run_inside).

    psi_full_us_per_second=0 keeps memory.pressure absent, modeling a kernel
    without PSI; a positive rate adds that many full-stall microseconds per
    second of wall time, so the modeled fraction does not depend on the
    sampling interval under host load. psi_switch_after_seconds with
    psi_late_us_per_second switches the rate mid-run, modeling a late thrash
    after a progressing phase.
    """
    def __init__(self, root, psi_full_us_per_second=0, psi_late_us_per_second=0,
                 psi_switch_after_seconds=None):
        self.root = Path(root)
        self.membership = self.root / 'self.cgroup'
        self.membership.write_text('0::/gate/workload\n')
        self.scope = self.root / 'cgroup' / 'gate' / 'workload'
        self.slice = self.root / 'cgroup' / 'gate'
        self.scope.mkdir(parents=True)
        self.counter = 0
        self.psi_total = 0
        self.psi_full_us_per_second = psi_full_us_per_second
        self.psi_late_us_per_second = psi_late_us_per_second
        self.psi_switch_after_seconds = psi_switch_after_seconds
        self._started = None
        self._until = None
        self._after = None
        self._previous = None
        self.write(self.scope, 0)
        self.write(self.slice, 0)
        if psi_full_us_per_second:
            self.write_pressure(self.scope, 0)
            self.write_pressure(self.slice, 0)

    @staticmethod
    def write(directory, count):
        # Atomic replacement keeps concurrent readers on a complete file.
        temporary = directory / 'memory.events.tmp'
        temporary.write_text(f'low 0\nhigh {count}\nmax 0\noom 0\noom_kill 0\noom_group 0\n')
        os.replace(temporary, directory / 'memory.events')

    @staticmethod
    def write_pressure(directory, total):
        temporary = directory / 'memory.pressure.tmp'
        temporary.write_text(
            f'some avg10=0.00 avg60=0.00 avg300=0.00 total={total}\n'
            f'full avg10=0.00 avg60=0.00 avg300=0.00 total={total}\n')
        os.replace(temporary, directory / 'memory.pressure')

    def start(self, until=None, after=None):
        """Advance until a time; `after` names a file that must exist first."""
        self._started = self._previous = time.monotonic()
        self._until = until
        self._after = after

    def advance(self):
        now = time.monotonic()
        if self._started is None or (self._until is not None and now >= self._until):
            return
        if self._after is not None and not self._after.exists():
            self._previous = now
            return
        self.counter += 1
        self.write(self.scope, self.counter)
        rate = self.psi_full_us_per_second
        if (self.psi_switch_after_seconds is not None
                and now >= self._started + self.psi_switch_after_seconds):
            rate = self.psi_late_us_per_second
        if rate:
            self.psi_total += int(rate * (now - self._previous))
            self.write_pressure(self.scope, self.psi_total)
            self.write_pressure(self.slice, self.psi_total)
        self._previous = now


class GateThrottleFailFast(unittest.TestCase):
    def run_inside(self, tree, env, command, poll=0.05):
        stderr = io.StringIO()

        def pause(seconds):
            REAL_SLEEP(seconds)
            tree.advance()

        with patch.dict(os.environ, env, clear=True), \
             patch.object(resources, 'poll_pause', side_effect=pause), \
             patch.object(resources.sys, 'platform', 'linux'), \
             patch.object(resources, 'SELF_CGROUP', tree.membership, create=True), \
             patch.object(resources, 'CGROUP_ROOT', tree.root / 'cgroup', create=True), \
             patch.object(resources, 'THROTTLE_POLL_SECONDS', poll, create=True), \
             patch.object(resources.subprocess, 'run'), \
             contextlib.redirect_stderr(stderr):
            result = resources.main(['--inside', '--', *command])
        return result, stderr.getvalue()

    def base_env(self, **overrides):
        env = {'NILS_CLI_GATE_SUPERVISOR_PID': str(os.getpid()),
               'NILS_CLI_GATE_SLICE': 'fixture.slice',
               'NILS_CLI_GATE_MEMORY_MAX_GIB': '16',
               'NILS_CLI_GATE_MEMORY_HIGH_GIB': '12',
               'NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS': '1',
               'NILS_CLI_GATE_RECEIPT': str(self.receipt)}
        env.update(overrides)
        return env

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.receipt = self.root / 'receipt.json'
        self.pid_file = self.root / 'workload.pid'

    def workload(self, seconds):
        return [sys.executable, '-c',
                'import os, sys, time; from pathlib import Path; '
                f'Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep({seconds})',
                str(self.pid_file)]

    def workload_pid(self):
        self.assertTrue(self.pid_file.exists(), 'workload never started')
        return int(self.pid_file.read_text())

    def test_sustained_throttle_without_a_pressure_file_is_passive(self):
        # The high counter rises in every window but memory.pressure is
        # absent: the counter alone cannot separate a progressing build from
        # thrashing, so the monitor stays passive instead of repeating the
        # counter-only false positive on kernels without PSI. The documented
        # 124 stop and its message are covered by the stall-fraction tests.
        tree = FakeGateCgroups(self.root)
        tree.start()
        result, output = self.run_inside(tree, self.base_env(), self.workload(2))
        self.assertEqual(result, 0)
        self.assertNotIn('gate stopped', output)

    def test_build_under_the_throttle_limit_is_unaffected(self):
        tree = FakeGateCgroups(self.root)
        command = [sys.executable, '-c', 'raise SystemExit(7)']
        result, output = self.run_inside(tree, self.base_env(
            NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS='5'), command)
        self.assertEqual(result, 7)
        self.assertNotIn('gate stopped', output)

    def test_brief_throttle_spike_below_the_limit_does_not_stop_the_build(self):
        tree = FakeGateCgroups(self.root)
        tree.start(until=time.monotonic() + .3)
        # The spike ends well before the limit; the build must still finish on its own.
        result, output = self.run_inside(tree, self.base_env(
            NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS='1'), self.workload(2))
        self.assertEqual(result, 0)
        self.assertNotIn('gate stopped', output)

    def test_unobservable_cgroup_files_never_stop_the_build(self):
        tree = FakeGateCgroups(self.root)
        (tree.scope / 'memory.events').unlink()
        (tree.slice / 'memory.events').unlink()
        command = [sys.executable, '-c', 'raise SystemExit(9)']
        result, output = self.run_inside(tree, self.base_env(), command)
        self.assertEqual(result, 9)
        self.assertNotIn('gate stopped', output)

    def test_progressing_cache_bound_build_over_high_is_not_stopped(self):
        # The pump raises the high counter in every window, but the full memory
        # stall grows ~1% of wall time: a cache-bound build that keeps
        # progressing over memory.high must finish, not die with exit 124.
        tree = FakeGateCgroups(self.root, psi_full_us_per_second=10_000)
        tree.start()
        result, output = self.run_inside(tree, self.base_env(), self.workload(2))
        self.assertEqual(result, 0)
        self.assertNotIn('gate stopped', output)

    def test_stalled_build_over_high_with_a_high_stall_fraction_is_stopped(self):
        # 900000us of full stall per second is ~90%: the thrashing side of
        # the signal, which the sustained counter streak alone cannot prove.
        tree = FakeGateCgroups(self.root, psi_full_us_per_second=900_000)
        tree.start(after=self.pid_file)
        result, output = self.run_inside(tree, self.base_env(), self.workload(STOP_LIMIT_SECONDS))
        self.assertEqual(result, 124, NOT_STOPPED)
        self.assertIn('stall fraction', output)
        self.assertIn('memory.high=12GiB', output)
        self.assertIn('NILS_CLI_GATE_MEMORY_HIGH_GIB', output)
        self.assertIn('NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS', output)
        self.assertIn('124', output)
        pid = self.workload_pid()
        self.assertFalse(process_running(pid), 'stalled workload survives the stop')

    def test_thrash_after_a_progressing_streak_is_stopped(self):
        # The pump runs ~1% full stall for four seconds (a cache-bound build
        # progressing over the cap) and then switches to ~90% (thrashing).
        # The trailing window must stop the workload instead of letting the
        # whole streak's near-1% average hide the thrash.
        tree = FakeGateCgroups(self.root, psi_full_us_per_second=10_000,
                               psi_late_us_per_second=900_000,
                               psi_switch_after_seconds=4.0)
        tree.start(after=self.pid_file)
        result, output = self.run_inside(tree, self.base_env(), self.workload(STOP_LIMIT_SECONDS))
        self.assertEqual(result, 124, NOT_STOPPED)
        self.assertIn('stall fraction', output)
        pid = self.workload_pid()
        self.assertFalse(process_running(pid), 'late-thrashing workload survives the stop')


class WorkerExitCleanup(unittest.TestCase):
    """An abnormal worker exit must not orphan the workload in its gate slice."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.pid_file = self.root / 'workload.pid'
        self.env = {'NILS_CLI_GATE_SUPERVISOR_PID': str(os.getpid())}

    def workload(self, seconds):
        return [sys.executable, '-c',
                'import os, sys, time; from pathlib import Path; '
                f'Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep({seconds})',
                str(self.pid_file)]

    def capture(self, captured):
        real = subprocess.Popen

        def popen(command, **kwargs):
            worker = real(command, **kwargs)
            captured.append(worker)
            return worker

        return popen

    def reap_or_report(self, captured):
        """Wait briefly for the workload; report whether it exited on its own."""
        worker = captured[0]
        deadline = time.monotonic() + 10
        while worker.poll() is None and time.monotonic() < deadline:
            REAL_SLEEP(.1)
        exited = worker.poll() is not None
        if not exited:
            worker.kill()
            worker.wait()
        return worker, exited

    def test_base_exception_stops_the_workload_group(self):
        # Model the gap between creating the file and writing the PID.
        self.pid_file.touch()
        captured = []
        windows = []

        def flaky_sleep(_seconds):
            # A callable side_effect runs on every call; a list would only
            # return its items. The first window lets the workload start and
            # publish its pid, since a fixed sleep races a slow interpreter
            # start under host load. The second call interrupts the worker.
            windows.append(_seconds)
            if len(windows) == 1:
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    if self.pid_file.read_text().isdigit():
                        return
                    REAL_SLEEP(.05)
                self.fail('workload did not publish a numeric PID within 10 seconds')
            raise KeyboardInterrupt('fixture interrupt')

        with patch.dict(os.environ, self.env, clear=True), \
             patch.object(resources.subprocess, 'Popen', side_effect=self.capture(captured)), \
             patch.object(resources, 'poll_pause', side_effect=flaky_sleep):
            with self.assertRaises(KeyboardInterrupt):
                resources.run_workload(self.workload(30), [], 30, 12, poll_seconds=.05)
        self.assertTrue(self.pid_file.exists(), 'workload never started')
        worker, exited = self.reap_or_report(captured)
        self.assertTrue(exited, 'workload survives the interrupted worker')
        pid = int(self.pid_file.read_text())
        self.assertEqual(pid, worker.pid, 'interrupted before PID publication')
        self.assertFalse(process_running(pid), 'orphaned workload still runs')

    def test_supervisor_death_stops_the_workload_with_a_named_exit(self):
        captured = []
        stderr = io.StringIO()
        with patch.dict(os.environ, self.env, clear=True), \
             patch.object(resources.subprocess, 'Popen', side_effect=self.capture(captured)), \
             patch.object(resources.os, 'kill', side_effect=ProcessLookupError), \
             contextlib.redirect_stderr(stderr):
            result = resources.run_workload(self.workload(8), [], 30, 12, poll_seconds=.05)
        self.reap_or_report(captured)
        self.assertEqual(result, 125)
        self.assertIn('supervisor', stderr.getvalue())
        self.assertIn('125', stderr.getvalue())


class ThrottleSignalUnits(unittest.TestCase):
    def test_memory_high_events_parses_the_counter(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            FakeGateCgroups.write(root, 17)
            self.assertEqual(resources.memory_high_events(root), 17)

    def test_memory_high_events_is_none_when_unobservable(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.assertIsNone(resources.memory_high_events(root))  # missing file
            (root / 'memory.events').write_text('low 0\nmax 0\n')  # no high counter
            self.assertIsNone(resources.memory_high_events(root))
            (root / 'memory.events').write_text('high not-a-number\n')
            self.assertIsNone(resources.memory_high_events(root))

    def test_psi_full_total_parses_the_counter(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            FakeGateCgroups.write_pressure(root, 1234)
            self.assertEqual(resources.psi_full_total(root), 1234)

    def test_psi_full_total_is_none_when_unobservable(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.assertIsNone(resources.psi_full_total(root))  # missing file
            (root / 'memory.pressure').write_text('some avg10=0.00 total=5\n')  # no full line
            self.assertIsNone(resources.psi_full_total(root))
            (root / 'memory.pressure').write_text('full avg10=0.00 total=not-a-number\n')
            self.assertIsNone(resources.psi_full_total(root))

    def test_stall_fraction_uses_the_trailing_window_not_the_whole_streak(self):
        # 200 seconds of ~1% full stall (a progressing cache-bound build)
        # followed by 30 seconds of ~90% (a late thrash): the whole-streak
        # average stays near 13%, while the trailing 30-second window
        # crosses the threshold, so the thrash is not diluted by the streak.
        samples = [(800.0 + tick, {'/c': tick * 10_000}) for tick in range(200)]
        total = samples[-1][1]['/c']
        for tick in range(1, 31):
            total += 900_000
            samples.append((1000.0 + tick, {'/c': total}))
        stalled, fraction = resources.memory_stall(samples, 30.0, samples[-1][0])
        whole_streak = ((samples[-1][1]['/c'] - samples[0][1]['/c'])
                        / (samples[-1][0] - samples[0][0]) / 1e6)
        self.assertLess(whole_streak, resources.PSI_STALL_FRACTION)
        self.assertTrue(stalled)
        self.assertGreaterEqual(fraction, resources.PSI_STALL_FRACTION)

    def test_unobservable_pressure_file_never_reports_a_stall(self):
        samples = [(1.0, {'/c': None}), (2.0, {'/c': None})]
        self.assertEqual(resources.memory_stall(samples, 30.0, 2.0), (False, None))

    def test_a_window_with_one_sample_does_not_decide(self):
        samples = [(1.0, {'/c': 0})]
        self.assertEqual(resources.memory_stall(samples, 30.0, 1.5), (False, None))

    def test_watch_directories_cover_the_scope_and_slice(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            membership = root / 'self.cgroup'
            membership.write_text('0::/gate/workload\n')
            (root / 'cgroup' / 'gate' / 'workload').mkdir(parents=True)
            with patch.object(resources, 'SELF_CGROUP', membership), \
                 patch.object(resources, 'CGROUP_ROOT', root / 'cgroup'):
                self.assertEqual(resources.throttle_watch_directories(),
                                 [root / 'cgroup' / 'gate' / 'workload', root / 'cgroup' / 'gate'])

    def test_watch_directories_reject_invalid_membership(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            membership = root / 'self.cgroup'
            for text in ('4:memory:/gate/workload\n', '0::gate/workload\n', '0::/gate/../etc\n', ''):
                membership.write_text(text)
                with patch.object(resources, 'SELF_CGROUP', membership), \
                     patch.object(resources, 'CGROUP_ROOT', root):
                    self.assertEqual(resources.throttle_watch_directories(), [])
            membership.unlink()
            with patch.object(resources, 'SELF_CGROUP', membership), \
                 patch.object(resources, 'CGROUP_ROOT', root):
                self.assertEqual(resources.throttle_watch_directories(), [])

    def test_stop_exit_code_is_documented(self):
        self.assertEqual(resources.THROTTLE_STOP_EXIT, 124)


if __name__ == '__main__':
    unittest.main()
