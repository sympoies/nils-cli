#!/usr/bin/env python3
"""Resource admission regressions; fake workloads, no compiler or systemd."""
import contextlib
import fcntl
import importlib.util
import io
import json
import multiprocessing
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import DEFAULT, patch

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location('gate_resources', ROOT / 'scripts/ci/gate-resources.py')
resources = importlib.util.module_from_spec(spec)
spec.loader.exec_module(resources)

# A replaced sleep ends each wait in these tests, not this limit. It only has to
# be long enough for one pass of acquire on a busy host.
SLOW_HOST_SECONDS = 30
SLOW_HOST_TESTS = []


def also_on_a_slow_host(test):
    """Run the test again with slow queue scans."""
    SLOW_HOST_TESTS.append(test)
    return test


def hold_slot(directory, started):
    lease = resources.GateSemaphore(Path(directory), 1).acquire(5)
    started.set()
    time.sleep(30)
    lease.close()


def legacy_first_ticket(directory, ticket_path):
    """Frozen pre-priority admission scanner, as shipped before issue #2556."""
    with resources.lock_file(directory / 'admission.lock') as admission:
        resources.fcntl.flock(admission, resources.fcntl.LOCK_EX)
        first = None
        for path in sorted(directory.glob('queue-*.lock')):
            if path == ticket_path:
                first = path
                break
            with resources.lock_file(path) as queued:
                if resources.try_lock(queued):
                    path.unlink(missing_ok=True)
                else:
                    first = path
                    break
        return first


def poll_previous_caller(directory, ticket_path, stack):
    if legacy_first_ticket(directory, ticket_path) != ticket_path:
        return False
    slot = stack.enter_context(resources.lock_file(directory / 'gate-0.lock'))
    if not resources.try_lock(slot):
        return False
    resources.write_owner(slot)
    return True


def wait_until(predicate, timeout=5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(.02)
    return predicate()


def process_running(pid):
    result = subprocess.run(['ps', '-o', 'stat=', '-p', str(pid)],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    return result.returncode == 0 and any(
        line.strip() and not line.strip().startswith('Z') for line in result.stdout.splitlines())


class GateUnits(unittest.TestCase):
    @contextlib.contextmanager
    def cancelled_wait(self, diagnostic=None):
        output = io.StringIO()
        with patch.object(resources.time, 'sleep', side_effect=InterruptedError('cancel wait')), \
             contextlib.redirect_stderr(output):
            with self.assertRaisesRegex(InterruptedError, 'cancel wait'):
                yield
        if diagnostic:
            self.assertRegex(output.getvalue(), diagnostic)

    @also_on_a_slow_host
    def test_stale_empty_active_slice_is_reaped_before_admission(self):
        unit = 'nilsgate' + 'a' * 32 + '.slice'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'gate-0.lock').write_text(json.dumps({'pid': 999999, 'slice': unit}))
            state = {'active': True}
            def show(*args, **kwargs):
                active = 'active' if state['active'] else 'inactive'
                return f'LoadState=loaded\nActiveState={active}\nControlGroup=/fixture/{unit}\nJob=\n'
            def read(path, *args, **kwargs):
                return {'cgroup.events': 'populated 0\n', 'cgroup.procs': '',
                        'cgroup.stat': 'nr_descendants 0\n'}[path.name]
            def stop(command, **kwargs):
                self.assertEqual(command, [resources.SYSTEMCTL, '--user', 'stop', unit])
                state['active'] = False
            with patch.object(resources.subprocess, 'check_output', side_effect=show), \
                 patch.object(resources.subprocess, 'run', side_effect=stop) as stopped, \
                 patch.object(Path, 'read_text', read), \
                 patch.object(resources.os, 'kill', side_effect=ProcessLookupError), \
                 patch.object(resources.time, 'sleep', side_effect=AssertionError('stale slice blocked admission')):
                lease = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)
                lease.close()
                stopped.assert_called_once()

    def test_stale_reaper_leaves_unsafe_slices_alone(self):
        unit = 'nilsgate' + 'a' * 32 + '.slice'
        output = f'LoadState=loaded\nActiveState=active\nControlGroup=/fixture/{unit}\nJob=\n'
        for case in ('process', 'descendant', 'live', 'foreign', 'changed'):
            with self.subTest(case=case):
                owner = {'pid': 12345, 'slice': 'foreign.slice' if case == 'foreign' else unit}
                reads = {'procs': 0}
                def read(path, *args, **kwargs):
                    if path.name == 'cgroup.procs':
                        reads['procs'] += 1
                        return '42\n' if case == 'process' or (case == 'changed' and reads['procs'] == 2) else ''
                    if path.name == 'cgroup.stat':
                        return 'nr_descendants 1\n' if case == 'descendant' else 'nr_descendants 0\n'
                    return 'populated 0\n'
                with patch.object(resources.subprocess, 'check_output', return_value=output), \
                     patch.object(resources.subprocess, 'run') as stop, \
                     patch.object(Path, 'read_text', read), \
                     patch.object(resources.os, 'kill', side_effect=None if case == 'live' else ProcessLookupError):
                    self.assertFalse(resources.reap_stale_slice(owner))
                    stop.assert_not_called()

    def test_stale_reaper_requires_each_safety_guard(self):
        unit = 'nilsgate' + 'b' * 32 + '.slice'
        foreign = 'foreign.slice'
        cases = ('missing_pid', 'bad_pid', 'zero_pid', 'negative_pid', 'permission',
                 'unloaded', 'inactive', 'job', 'foreign', 'basename', 'relative',
                 'traversal', 'populated', 'missing_file', 'unreadable_file')
        for case in cases:
            with self.subTest(case=case):
                selected = foreign if case == 'foreign' else unit
                owner = {'pid': 12345, 'slice': selected}
                if case == 'missing_pid':
                    del owner['pid']
                elif case == 'bad_pid':
                    owner['pid'] = '12345'
                elif case == 'zero_pid':
                    owner['pid'] = 0
                elif case == 'negative_pid':
                    owner['pid'] = -1
                group = f'/fixture/{selected}'
                if case == 'basename':
                    group = '/fixture/other.slice'
                elif case == 'relative':
                    group = f'fixture/{unit}'
                elif case == 'traversal':
                    group = f'/fixture/../{unit}'
                load = 'not-found' if case == 'unloaded' else 'loaded'
                active = 'inactive' if case == 'inactive' else 'active'
                job = '42' if case == 'job' else ''
                output = f'LoadState={load}\nActiveState={active}\nControlGroup={group}\nJob={job}\n'
                def read(path, *args, **kwargs):
                    if case == 'missing_file':
                        raise FileNotFoundError()
                    if case == 'unreadable_file':
                        raise PermissionError()
                    return {'cgroup.procs': '', 'cgroup.stat': 'nr_descendants 0\n',
                            'cgroup.events': 'populated 1\n' if case == 'populated' else 'populated 0\n'}[path.name]
                error = PermissionError if case == 'permission' else ProcessLookupError
                with patch.object(resources.os, 'kill', side_effect=error) as probe, \
                     patch.object(resources.subprocess, 'check_output', return_value=output), \
                     patch.object(resources.subprocess, 'run') as stop, \
                     patch.object(Path, 'read_text', read):
                    self.assertFalse(resources.reap_stale_slice(owner))
                    stop.assert_not_called()
                    if case in ('missing_pid', 'bad_pid', 'zero_pid', 'negative_pid', 'foreign'):
                        probe.assert_not_called()

    def test_timeout_removes_ticket_after_retaining_fifo_position(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            earlier = root / 'queue-00000000000000000000-earlier.lock'
            later = root / 'queue-99999999999999999999-later.lock'
            with resources.lock_file(earlier) as predecessor, resources.lock_file(later) as successor:
                resources.try_lock(predecessor)
                resources.try_lock(successor)
                clock = [100.0]
                original = []
                notices = io.StringIO()
                def advance(seconds):
                    clock[0] += seconds
                    tickets = [path for path in root.glob('queue-*.lock')
                               if path not in (earlier, later)]
                    self.assertEqual(len(tickets), 1)
                    self.assertEqual(json.loads(tickets[0].read_text())['priority'], 'normal')
                    identity = (tickets[0].name, tickets[0].stat().st_ino)
                    if not original:
                        original.append(identity)
                    self.assertEqual(identity, original[0], 'waiter lost its original ticket')
                    self.assertLess(clock[0], 113, 'waiter did not time out')
                with patch.object(resources.time, 'monotonic', side_effect=lambda: clock[0]), \
                     patch.object(resources.time, 'sleep', side_effect=advance), \
                     contextlib.redirect_stderr(notices):
                    with self.assertRaisesRegex(RuntimeError, 'queue timed out.*NILS_CLI_GATE_TIMEOUT_SECONDS'):
                        resources.GateSemaphore(root, 1).acquire(12)
                self.assertGreaterEqual(clock[0], 112)
                self.assertGreaterEqual(notices.getvalue().count('still queued'), 2)
                self.assertFalse([path for path in root.glob('queue-*.lock') if path not in (earlier, later)])

    @also_on_a_slow_host
    def test_urgent_ticket_passes_two_normal_waiters_and_is_auditable(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with contextlib.ExitStack() as stack:
                for index in range(2):
                    ticket = stack.enter_context(resources.lock_file(
                        root / f'queue-{index:020d}-normal.lock'))
                    resources.try_lock(ticket)  # legacy metadata-free normal tickets
                env = {'XDG_STATE_HOME': directory, 'NILS_CLI_GATE_PRIORITY': 'urgent',
                       'NILS_CLI_GATE_TIMEOUT_SECONDS': str(SLOW_HOST_SECONDS)}
                def launch(*args, **kwargs):
                    semaphore = resources.GateSemaphore(resources.state_directory(), 1)
                    self.assertIn('priority=urgent', semaphore.holders())
                    return DEFAULT
                with patch.dict(os.environ, env, clear=True), \
                     patch.object(resources, 'state_directory', return_value=root), \
                     patch.object(resources.time, 'sleep',
                                  side_effect=AssertionError('urgent blocked by normal waiters')), \
                     patch.object(resources.subprocess, 'Popen', side_effect=launch) as process:
                    process.return_value.wait.return_value = 0
                    self.assertEqual(resources.run_gate(['true'], False), 0)

    @also_on_a_slow_host
    def test_old_and_new_writers_keep_arrival_order(self):
        # Model the previous writer on a current interpreter and the new
        # writer on an interpreter whose monotonic_ns() starts near zero.
        now = 93_801_000_000_000
        for old_first in (True, False):
            with self.subTest(old_first=old_first), tempfile.TemporaryDirectory() as directory, \
                 contextlib.ExitStack() as stack:
                root = Path(directory)
                holder = stack.enter_context(resources.lock_file(root / 'gate-0.lock'))
                self.assertTrue(resources.try_lock(holder))
                old_stamp = now - 1000 if old_first else now + 1000
                old = root / f'queue-{old_stamp:020d}-old.lock'

                def publish_old():
                    ticket = stack.enter_context(resources.lock_file(old))
                    self.assertTrue(resources.try_lock(ticket))
                    resources.write_owner(ticket)

                if old_first:
                    publish_old()

                def poll_first(_):
                    if not old_first:
                        publish_old()
                    holder.close()
                    admitted = poll_previous_caller(root, old, stack)
                    self.assertEqual(admitted, old_first, 'previous caller admitted out of order')
                    if admitted:
                        old.unlink()
                        stack.close()  # Previous caller finishes before the next poll.

                with patch.object(resources.time, 'clock_gettime_ns', return_value=now), \
                     patch.object(resources.time, 'monotonic_ns', return_value=4_500_000), \
                     patch.object(resources.time, 'sleep', side_effect=poll_first) as poll:
                    lease = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)
                    lease.close()
                    poll.assert_called_once()
                    if not old_first:
                        self.assertTrue(poll_previous_caller(root, old, stack))

    def test_queue_age_uses_gate_clock(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stamp = 112_000_000_000_000_000
            ticket = root / f'queue-{stamp:020d}-aged.lock'
            with resources.lock_file(ticket) as queued:
                resources.try_lock(queued)
                with patch.object(resources.time, 'clock_gettime_ns',
                                  return_value=stamp + 120 * 10**9):
                    self.assertIn('age=120s', resources.GateSemaphore(root, 1).holders())

    @also_on_a_slow_host
    def test_wall_clock_steps_do_not_change_order_or_age(self):
        # Stamps and age come from the shared gate clock, so stepping the
        # wall clock between publications changes neither.
        start = 112_000_000_000_000_000
        base_wall = 1_700_000_000_000_000_000
        cases = {
            'wall clock steps back': base_wall - 3600 * 10**9,
            'wall clock steps forward': base_wall + 3600 * 10**9,
        }
        for label, stepped_wall in cases.items():
            with self.subTest(label=label), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                walls = iter([base_wall, stepped_wall])
                wall = [stepped_wall]
                def time_ns():
                    try:
                        wall[0] = next(walls)
                    except StopIteration:
                        pass
                    return wall[0]
                readings = iter([start, start + 120 * 10**9])
                reading = [start + 120 * 10**9]
                def clock_gettime_ns(*args):
                    try:
                        reading[0] = next(readings)
                    except StopIteration:
                        pass
                    return reading[0]
                def enqueue_second(_):
                    outer = next(path for path in root.glob('queue-*.lock'))
                    def inspect_order(_):
                        queued = [path for path, _ in resources.GateSemaphore(root, 1).queued()]
                        self.assertEqual(len(queued), 2)
                        second = next(path for path in queued if path != outer)
                        self.assertEqual(queued, [outer, second],
                                         'later caller overtook the earlier ticket')
                        self.assertIn('age=120s', resources.GateSemaphore(root, 1).holders())
                        raise InterruptedError('cancel wall-step fixture')
                    with patch.object(resources.time, 'sleep', side_effect=inspect_order):
                        with self.assertRaisesRegex(InterruptedError, 'cancel wall-step fixture'):
                            resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False)
                    raise InterruptedError('cancel wall-step fixture')
                with patch.object(resources.time, 'time_ns', side_effect=time_ns), \
                     patch.object(resources.time, 'clock_gettime_ns', side_effect=clock_gettime_ns), \
                     patch.object(resources.time, 'sleep', side_effect=enqueue_second):
                    with self.assertRaisesRegex(InterruptedError, 'cancel wall-step fixture'):
                        resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False)

    @also_on_a_slow_host
    def test_equal_gate_clock_readings_keep_arrival_order(self):
        # Equal clock readings must not fall back to random UUID order: the
        # later ticket takes the largest queued stamp plus one.
        start = 112_000_000_000_000_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def enqueue_second(_):
                outer = next(path for path in root.glob('queue-*.lock'))
                def inspect_order(_):
                    queued = [path for path, _ in resources.GateSemaphore(root, 1).queued()]
                    self.assertEqual(len(queued), 2)
                    second = next(path for path in queued if path != outer)
                    self.assertEqual(queued, [outer, second],
                                     'later caller overtook the earlier ticket')
                    self.assertEqual(int(second.name.split('-')[1]),
                                     int(outer.name.split('-')[1]) + 1)
                    raise InterruptedError('cancel equal-reading fixture')
                with patch.object(resources.time, 'sleep', side_effect=inspect_order):
                    with self.assertRaisesRegex(InterruptedError, 'cancel equal-reading fixture'):
                        resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False)
                raise InterruptedError('cancel equal-reading fixture')
            with patch.object(resources.time, 'clock_gettime_ns', return_value=start), \
                 patch.object(resources.time, 'sleep', side_effect=enqueue_second):
                with self.assertRaisesRegex(InterruptedError, 'cancel equal-reading fixture'):
                    resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False)

    @also_on_a_slow_host
    def test_new_writer_stamp_ignores_monotonic_ns(self):
        # A near-zero monotonic_ns() origin (Python 3.9 on macOS) must not
        # leak into a new writer's stamp.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def inspect_stamp(_):
                ticket = next(path for path in root.glob('queue-*.lock'))
                self.assertGreater(int(ticket.name.split('-')[1]), 10**9)
                self.assertNotEqual(int(ticket.name.split('-')[1]), 4500000)
                raise InterruptedError('cancel monotonic-origin fixture')
            with patch.object(resources.time, 'monotonic_ns', return_value=4500000), \
                 patch.object(resources.time, 'sleep', side_effect=inspect_stamp):
                with self.assertRaisesRegex(InterruptedError, 'cancel monotonic-origin fixture'):
                    resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False)

    @also_on_a_slow_host
    def test_queued_priority_age_fifo_and_memory_protection(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            earlier = root / 'queue-0-00000000000000000000-urgent.lock'
            with resources.lock_file(earlier) as predecessor:
                resources.try_lock(predecessor)
                resources.write_owner(predecessor)
                predecessor.seek(0)
                owner = json.load(predecessor)
                owner['priority'] = 'urgent'
                predecessor.seek(0)
                predecessor.truncate()
                json.dump(owner, predecessor)
                predecessor.flush()
                def inspect_wait(_):
                    semaphore = resources.GateSemaphore(root, 1)
                    output = semaphore.holders()
                    self.assertEqual(output.count('priority=urgent'), 2)
                    self.assertEqual(output.count('age='), 2)
                    tickets = sorted(root.glob('queue-*.lock'))
                    self.assertEqual(json.loads(tickets[-1].read_text())['priority'], 'urgent')
                    raise InterruptedError('cancel queued invocation')
                with patch.object(resources.time, 'sleep', side_effect=inspect_wait):
                    with self.assertRaisesRegex(InterruptedError, 'cancel queued invocation'):
                        resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, priority='urgent')
                predecessor.close()
                earlier.unlink()
            # Urgent admission still requires the memory predicate to pass.
            with patch.object(resources.time, 'sleep', side_effect=InterruptedError('memory blocked')):
                with self.assertRaisesRegex(InterruptedError, 'memory blocked'):
                    resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False, priority='urgent')
            self.assertFalse(list(root.glob('queue-*.lock')))

    @also_on_a_slow_host
    def test_urgent_waiter_does_not_preempt_a_running_holder(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            holder = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)
            before = (root / 'gate-0.lock').read_text()
            try:
                with patch.object(resources.time, 'sleep', side_effect=InterruptedError('still held')):
                    with self.assertRaisesRegex(InterruptedError, 'still held'):
                        resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, priority='urgent')
                self.assertEqual((root / 'gate-0.lock').read_text(), before)
            finally:
                holder.close()

    def test_waiter_sees_holder_progress_without_affecting_admission(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.ExitStack() as stack:
            root = Path(directory)
            holder = stack.enter_context(contextlib.closing(
                resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)))
            waiter = resources.GateSemaphore(root, 1)
            with self.cancelled_wait('progress unknown'):
                waiter.acquire(SLOW_HOST_SECONDS)
            for invalid in (b'broken data', b'nextest 8 7 1', b'\xff'):
                holder.progress.write_bytes(invalid)
                with self.cancelled_wait('progress unknown'):
                    waiter.acquire(SLOW_HOST_SECONDS)
            holder.progress.write_text('lane clippy\n')
            with self.cancelled_wait('lane=clippy'):
                waiter.acquire(SLOW_HOST_SECONDS)
            with subprocess.Popen([sys.executable, '-c', 'import sys; sys.stdin.read()',
                                   '--exact', 'suite::example'], stdin=subprocess.PIPE) as child:
                try:
                    holder.progress.write_text(f'nextest 17 20 {os.getpid()}\n')
                    os.utime(holder.progress, (100, 100))
                    with patch.object(resources.time, 'time', return_value=142):
                        message = waiter.holders()
                    self.assertIn('lane=nextest 17/20 running=suite::example changed=42s ago',
                                  message)
                    self.assertIn(f'worktree={Path.cwd().name}', message)
                    self.assertNotIn(str(Path.cwd().parent), message)
                    self.assertIsNone(child.poll())
                finally:
                    child.stdin.close()
            holder.close()
            self.assertFalse(holder.progress.exists())

    @also_on_a_slow_host
    def test_previous_normal_consumer_defers_to_live_urgent_after_holder_exits(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.ExitStack() as stack:
            root = Path(directory)
            normal = []
            for index in range(2):
                path = root / f'queue-{index:020d}-legacy.lock'
                ticket = stack.enter_context(resources.lock_file(path))
                resources.try_lock(ticket)
                normal.append(path)
            # Obtain the holder independently of the queued normal callers.
            holder = resources.lock_file(root / 'gate-0.lock')
            resources.try_lock(holder)
            resources.write_owner(holder)
            def previous_consumer_runs_first(_):
                holder.close()
                self.assertFalse(poll_previous_caller(root, normal[0], stack),
                                 'previous normal consumer admitted ahead of live urgent')
            try:
                with patch.object(resources.time, 'sleep', side_effect=previous_consumer_runs_first):
                    lease = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, priority='urgent')
                    lease.close()
                self.assertEqual(legacy_first_ticket(root, normal[0]), normal[0])
            finally:
                holder.close()

    @also_on_a_slow_host
    def test_previous_scanner_preserves_urgent_and_legacy_fifo_and_queue_age(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.ExitStack() as stack:
            root = Path(directory)
            normal = []
            for index in range(2):
                path = root / f'queue-{index:020d}-legacy.lock'
                ticket = stack.enter_context(resources.lock_file(path))
                resources.try_lock(ticket)
                normal.append(path)
            def enqueue_second(_):
                first = next(path for path in root.glob('queue-*.lock') if path not in normal)
                def inspect_order(_):
                    second = next(path for path in root.glob('queue-*.lock')
                                  if path not in [*normal, first])
                    self.assertEqual(sorted(root.glob('queue-*.lock')), [first, second, *normal])
                    self.assertEqual(legacy_first_ticket(root, normal[0]), first)
                    diagnostics = resources.GateSemaphore(root, 1).holders()
                    urgent = [item for item in diagnostics.split('; ') if 'priority=urgent' in item]
                    self.assertEqual(len(urgent), 2)
                    for item in urgent:
                        self.assertIn('age=0s', item)
                    raise InterruptedError('cancel FIFO fixture')
                with patch.object(resources.time, 'sleep', side_effect=inspect_order):
                    with self.assertRaisesRegex(InterruptedError, 'cancel FIFO fixture'):
                        resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False, priority='urgent')
                raise InterruptedError('cancel FIFO fixture')
            with patch.object(resources.time, 'sleep', side_effect=enqueue_second):
                with self.assertRaisesRegex(InterruptedError, 'cancel FIFO fixture'):
                    resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, lambda: False, priority='urgent')
            self.assertEqual(list(sorted(root.glob('queue-*.lock'))), normal)
            self.assertEqual(legacy_first_ticket(root, normal[0]), normal[0])
            stack.close()
            self.assertIsNone(legacy_first_ticket(root, root / 'absent-ticket'))

    def test_invalid_priority_is_rejected_before_queueing(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch.dict(os.environ, {'XDG_STATE_HOME': directory,
                                         'NILS_CLI_GATE_PRIORITY': 'unexpected'}, clear=True), \
                 patch.object(resources, 'GateSemaphore') as semaphore, \
                 patch.object(resources.subprocess, 'Popen'):
                with self.assertRaisesRegex(ValueError, 'NILS_CLI_GATE_PRIORITY'):
                    resources.run_gate(['true'], False)
                semaphore.assert_not_called()

    def test_invalid_throttle_seconds_is_rejected_before_queueing(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch.dict(os.environ, {'XDG_STATE_HOME': directory,
                                         'NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS': '0'}, clear=True), \
                 patch.object(resources, 'GateSemaphore') as semaphore, \
                 patch.object(resources.subprocess, 'Popen'):
                with self.assertRaisesRegex(ValueError, 'NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS'):
                    resources.run_gate(['true'], False)
                semaphore.assert_not_called()

    def test_impossible_memory_floor_fails_before_queueing(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch.dict(os.environ, {'XDG_STATE_HOME': directory}, clear=True), \
                 patch.object(resources, 'available_memory', return_value=32 * resources.GIB), \
                 patch.object(resources, 'total_memory', return_value=8 * resources.GIB, create=True), \
                 patch.object(resources, 'GateSemaphore') as semaphore, \
                 patch.object(resources.subprocess, 'call', return_value=0), \
                 patch.object(resources.subprocess, 'run'):
                with self.assertRaisesRegex(RuntimeError, 'NILS_CLI_GATE_MIN_AVAILABLE_GIB.*capacity'):
                    resources.run_gate(['true'], True)
                semaphore.assert_not_called()
            self.assertFalse(list(Path(directory).rglob('queue-*.lock')))

    def test_mac_sigterm_stops_workload_and_descendant_before_readmission(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            helper = root / 'gate-resources.py'
            helper.write_text('import sys\nsys.platform = "darwin"\n' +
                              (ROOT / 'scripts/ci/gate-resources.py').read_text())
            parent_pid, descendant_pid = root / 'parent.pid', root / 'descendant.pid'
            descendant = ('import os, signal, sys, time; from pathlib import Path; '
                          'signal.signal(signal.SIGTERM, signal.SIG_IGN); '
                          'Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep(30)')
            workload = ('import os, subprocess, sys, time; from pathlib import Path; '
                        'Path(sys.argv[1]).write_text(str(os.getpid())); '
                        'subprocess.Popen([sys.executable, "-c", sys.argv[3], sys.argv[2]]); '
                        'time.sleep(30)')
            state = root / 'state'
            env = dict(os.environ, NILS_CLI_RESOURCE_STATE_DIR=str(state), NILS_CLI_GATE_SLOTS='1')
            supervisor = subprocess.Popen(
                [sys.executable, str(helper), '--', sys.executable, '-c', workload,
                 str(parent_pid), str(descendant_pid), descendant], env=env,
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                self.assertTrue(wait_until(lambda: parent_pid.exists() and descendant_pid.exists()))
                pids = [int(path.read_text()) for path in (parent_pid, descendant_pid)]
                supervisor.terminate()
                self.assertEqual(supervisor.wait(timeout=8), 143)
                self.assertFalse(any(map(process_running, pids)),
                                 'workload survives supervisor termination')
                with patch.object(resources.time, 'sleep', side_effect=AssertionError('slot is still held')):
                    lease = resources.GateSemaphore(state, 1).acquire(SLOW_HOST_SECONDS)
                self.assertFalse(any(map(process_running, pids)))
                lease.close()
            finally:
                for path in (parent_pid, descendant_pid):
                    if path.exists():
                        try:
                            os.kill(int(path.read_text()), signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                if supervisor.poll() is None:
                    supervisor.kill()
                supervisor.wait(timeout=5)

    def test_nested_single_slot_gate_fails_before_launch(self):
        with tempfile.TemporaryDirectory() as directory:
            env = {'XDG_STATE_HOME': directory, 'NILS_CLI_RUNNER_MAX': '1',
                   'NILS_CLI_CONTAINED_RUNNER_ACTIVE': '1'}
            with patch.dict(os.environ, env, clear=True), \
                 patch.object(resources, 'available_memory', return_value=32 * resources.GIB), \
                 patch.object(resources.subprocess, 'call', return_value=0) as launch, \
                 patch.object(resources.subprocess, 'run'):
                with self.assertRaisesRegex(RuntimeError, 'NILS_CLI_RUNNER_MAX.*2'):
                    resources.run_gate(['true'], True)
                launch.assert_not_called()

    def test_mac_background_helper_does_not_retain_gate_slot(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            helper = root / 'gate-resources.py'
            helper.write_text('import sys\nsys.platform = "darwin"\n' +
                              (ROOT / 'scripts/ci/gate-resources.py').read_text())
            state = root / 'state'
            pid_file = root / 'background.pid'
            foreground = (
                'import subprocess, sys; from pathlib import Path; '
                'child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"], '
                'close_fds=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); '
                'Path(sys.argv[1]).write_text(str(child.pid))')
            env = dict(os.environ, NILS_CLI_RESOURCE_STATE_DIR=str(state),
                       NILS_CLI_GATE_UPGRADE_LOCK=str(root / 'upgrade'))
            try:
                result = subprocess.run([sys.executable, str(helper), '--', sys.executable,
                                         '-c', foreground, str(pid_file)], env=env,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                                        timeout=5)
                self.assertEqual(result.returncode, 0, result.stderr.decode())
                os.kill(int(pid_file.read_text()), 0)  # helper remains alive
                with resources.lock_file(root / 'upgrade') as main:
                    self.assertTrue(resources.try_lock(main), 'helper holds the upgrade lock')
                with patch.object(resources.time, 'sleep', side_effect=AssertionError('helper holds the slot')):
                    lease = resources.GateSemaphore(state, 1).acquire(SLOW_HOST_SECONDS)
                lease.close()
            finally:
                if pid_file.exists():
                    try:
                        os.kill(int(pid_file.read_text()), signal.SIGTERM)
                    except ProcessLookupError:
                        pass

    @also_on_a_slow_host
    def test_crashed_holder_and_stale_ticket_are_recovered(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            started = multiprocessing.Event()
            holder = multiprocessing.Process(target=hold_slot, args=(directory, started))
            holder.start()
            try:
                self.assertTrue(started.wait(5))
                with self.cancelled_wait('holders: pid=.*since='):
                    resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)
                holder.kill()
                holder.join(5)
                (root / 'queue-00000000000000000000-stale.lock').touch()
                lease = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)
                lease.close()
                self.assertFalse(list(root.glob('queue-*')))
            finally:
                if holder.is_alive():
                    holder.kill()
                holder.join(5)

    @also_on_a_slow_host
    def test_fifo_waiters_do_not_pass_an_earlier_live_ticket(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            ticket = resources.lock_file(root / 'queue-00000000000000000000-live.lock')
            resources.try_lock(ticket)
            try:
                with self.cancelled_wait('gate still queued'):
                    resources.GateSemaphore(root, 2).acquire(SLOW_HOST_SECONDS)
            finally:
                ticket.close()
            lease = resources.GateSemaphore(root, 2).acquire(SLOW_HOST_SECONDS)
            lease.close()

    @also_on_a_slow_host
    def test_insufficient_memory_never_admits_work(self):
        with tempfile.TemporaryDirectory() as directory:
            with self.cancelled_wait('waiting for memory'):
                resources.GateSemaphore(Path(directory), 1).acquire(SLOW_HOST_SECONDS, lambda: False)

    def test_queue_tests_pass_when_every_queue_scan_is_slow(self):
        # On a busy host the first pass of acquire can take longer than a short
        # limit. It then reports a timeout instead of the state under test.
        monotonic, scan = time.monotonic, resources.GateSemaphore.queued
        delay = [0]

        def slow_scan(semaphore):
            delay[0] += 1
            return scan(semaphore)

        for test in SLOW_HOST_TESTS:
            with self.subTest(test.__name__), patch.object(resources.GateSemaphore, 'queued', slow_scan), \
                 patch.object(resources.time, 'monotonic', side_effect=lambda: monotonic() + delay[0]):
                test(self)

    def test_scope_and_shared_slice_properties(self):
        unit = 'nilsgate' + 'a' * 32 + '.slice'
        command = resources.scope_command(['bash', 'checks.sh'], unit, 12, 16)
        self.assertEqual(command, [
            '/usr/bin/systemd-run', '--user', '--scope', '--quiet', f'--slice={unit}',
            '--property=MemoryHigh=12G', '--property=MemoryMax=16G',
            '--property=MemorySwapMax=0', '--property=OOMPolicy=kill',
            '--', 'bash', 'checks.sh'])
        self.assertEqual(resources.slice_command(unit, 12, 16), [
            '/usr/bin/systemctl', '--user', 'set-property', '--runtime', unit,
            'MemoryHigh=12G', 'MemoryMax=16G', 'MemorySwapMax=0'])

    def test_mac_fallback_propagates_bounded_threads_and_jobs(self):
        with tempfile.TemporaryDirectory() as directory:
            env = {'XDG_STATE_HOME': directory, 'NILS_CLI_RUNNER_MAX': '2',
                   'NEXTEST_TEST_THREADS': '32', 'RUST_TEST_THREADS': '1', 'CARGO_BUILD_JOBS': '64'}
            with patch.dict(os.environ, env, clear=True), patch.object(resources.subprocess, 'Popen') as launch:
                launch.return_value.wait.return_value = 0
                self.assertEqual(resources.run_gate(['true'], False), 0)
                self.assertEqual(os.environ['NEXTEST_TEST_THREADS'], '2')
                self.assertEqual(os.environ['RUST_TEST_THREADS'], '1')
                self.assertEqual(os.environ['CARGO_BUILD_JOBS'], '2')
                self.assertTrue(launch.call_args.kwargs['pass_fds'])
                self.assertTrue(launch.call_args.kwargs['start_new_session'])

    def test_ticket_publication_is_serialized_with_queue_scans(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            original = resources.lock_file
            def inspect_publication(path):
                if path.name.startswith('queue-'):
                    with original(root / 'admission.lock') as scanner:
                        self.assertFalse(resources.try_lock(scanner),
                                         'a scanner can see an unlocked live ticket')
                return original(path)
            with patch.object(resources, 'lock_file', side_effect=inspect_publication):
                lease = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)
                lease.close()

    def test_interrupted_owner_metadata_write_is_recovered(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'gate-0.lock').write_text('{"pid":')
            lease = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS)
            lease.close()
            self.assertIn('since', (root / 'gate-0.lock').read_text())

    @also_on_a_slow_host
    def test_crashed_gate_waits_for_its_slice_to_drain(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            lease = resources.GateSemaphore(root, 1).acquire(SLOW_HOST_SECONDS, slice_name='nilsgate' + 'a' * 32 + '.slice')
            lease.close()  # supervisor gone, slice still running
            with self.cancelled_wait('holders: pid='):
                resources.GateSemaphore(root, 1, quiescent=lambda _: False).acquire(SLOW_HOST_SECONDS)
            lease = resources.GateSemaphore(root, 1, quiescent=lambda _: True).acquire(SLOW_HOST_SECONDS)
            lease.close()

    @also_on_a_slow_host
    def test_gate_holds_admission_until_slice_cleanup_returns(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env = {'XDG_STATE_HOME': directory, 'NILS_CLI_RUNNER_MAX': '2',
                   'NILS_CLI_GATE_UPGRADE_LOCK': str(root / 'upgrade')}
            def cleanup(*args, **kwargs):
                with resources.lock_file(root / 'upgrade') as main:
                    self.assertFalse(resources.try_lock(main))
                with self.cancelled_wait():
                    resources.GateSemaphore(resources.state_directory(), 1).acquire(SLOW_HOST_SECONDS)
            with patch.dict(os.environ, env, clear=True), \
                 patch.object(resources, 'available_memory', return_value=32 * resources.GIB), \
                 patch.object(resources, 'total_memory', return_value=32 * resources.GIB), \
                 patch.object(resources.subprocess, 'call', return_value=0), \
                 patch.object(resources.subprocess, 'run', side_effect=cleanup):
                self.assertEqual(resources.run_gate(['true'], True), 0)

    def test_path_shadows_cannot_select_the_noop_or_replace_systemd(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            marker = root / 'shadow-called'
            for name in ('uname', 'systemd-run', 'systemctl'):
                executable = root / name
                executable.write_text(f'#!/bin/sh\ntouch "{marker}"\necho Darwin\n')
                executable.chmod(0o755)
            with patch.dict(os.environ, {'PATH': directory}), \
                 patch.object(resources.sys, 'platform', 'linux'), \
                 patch.object(resources, 'validate_systemd') as validate, \
                 patch.object(resources, 'run_gate', return_value=0) as gate:
                self.assertEqual(resources.main(['--', 'true']), 0)
                validate.assert_called_once()
                gate.assert_called_once_with(['true'], True)
            self.assertFalse(marker.exists())
            self.assertEqual(resources.scope_command(['true'], 'unit', 12, 16)[0],
                             '/usr/bin/systemd-run')
            self.assertEqual(resources.slice_command('unit', 12, 16)[0], '/usr/bin/systemctl')

    def test_default_runner_limit_has_floor_and_ceiling(self):
        self.assertEqual(resources.runner_limit(1, 0), 1)
        self.assertEqual(resources.runner_limit(64, 64 * resources.GIB), 2)
        self.assertEqual(resources.runner_limit(8, 4 * resources.GIB), 1)


class UpgradeLock(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.lock = self.root / 'upgrade'
        self.entry = self.root / 'upgrade.entry'
        self.state = self.root / 'state'
        self.env = dict(os.environ, NILS_CLI_GATE_UPGRADE_LOCK=str(self.lock),
                        NILS_CLI_RESOURCE_STATE_DIR=str(self.state), NILS_CLI_GATE_SLOTS='2')
        self.helper = self.root / 'gate-resources.py'
        self.helper.write_text('import sys\nsys.platform = "darwin"\n' +
                               (ROOT / 'scripts/ci/gate-resources.py').read_text())
        self.command = [sys.executable, str(self.helper), '--', sys.executable, '-c']

    def run_command(self, code, **settings):
        return subprocess.run([*self.command, code], env=dict(self.env, **settings),
                              capture_output=True, text=True, timeout=10)

    def test_unset_is_silent_and_does_not_mark_a_holder(self):
        del self.env['NILS_CLI_GATE_UPGRADE_LOCK']
        result = self.run_command('import os; print(os.getenv("NILS_CLI_UPGRADE_LOCK_HOLDER"))')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), 'None')
        self.assertNotIn('upgrade', result.stderr)
        self.assertEqual(list(self.root.glob('upgrade*')), [])

    def test_unusable_path_fails_before_work(self):
        self.lock.mkdir()
        result = self.run_command('print("ran")')
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn(str(self.lock), result.stderr)
        self.assertEqual(result.stdout, '')

    @contextlib.contextmanager
    def running_gate(self):
        started = self.root / 'started'
        code = ('import os, sys; from pathlib import Path; '
                'Path(sys.argv[1]).write_text(str(os.getenv("NILS_CLI_UPGRADE_LOCK_HOLDER"))); '
                'sys.stdin.read()')
        with subprocess.Popen([*self.command, code, str(started)], stdin=subprocess.PIPE,
                              env=self.env) as gate:
            try:
                self.assertTrue(wait_until(lambda: started.exists() and started.read_text()))
                self.assertEqual(started.read_text(), str(gate.pid))
                yield gate
            finally:
                gate.stdin.close()

    def test_queued_gate_does_not_touch_either_lock(self):
        self.state.mkdir()
        self.env['NILS_CLI_GATE_SLOTS'] = '1'
        slot = resources.GateSemaphore(self.state, 1).acquire(5)
        with subprocess.Popen([*self.command, 'pass'], env=self.env) as gate:
            try:
                self.assertTrue(wait_until(lambda: list(self.state.glob('queue-*.lock'))))
                self.assertFalse(self.entry.exists())
                self.assertFalse(self.lock.exists())
            finally:
                slot.close()
            self.assertEqual(gate.wait(timeout=5), 0)

    def test_waiting_upgrader_precedes_new_gate_but_not_nested_gate(self):
        with self.running_gate() as first, resources.lock_file(self.entry) as entry, \
                resources.lock_file(self.lock) as main:
            fcntl.flock(main, fcntl.LOCK_SH | fcntl.LOCK_NB)
            fcntl.flock(main, fcntl.LOCK_UN)
            self.assertTrue(resources.try_lock(entry))
            self.assertFalse(resources.try_lock(main))
            nested = self.run_command('print("nested")', NILS_CLI_UPGRADE_LOCK_HOLDER=str(first.pid))
            self.assertEqual(nested.returncode, 0, nested.stderr)
            self.assertEqual(nested.stdout.strip(), 'nested')

            notice = self.root / 'notice'
            with notice.open('w') as log, subprocess.Popen(
                    [*self.command, 'print("ran")'], env=self.env,
                    stdout=subprocess.PIPE, stderr=log, text=True) as new:
                def waiting_on(path):
                    self.assertTrue(wait_until(lambda: f'waiting for upgrade lock {path} ' in notice.read_text()
                                               or new.poll() is not None))
                    self.assertIsNone(new.poll(), notice.read_text())

                try:
                    waiting_on(self.entry)
                    first.stdin.close()
                    self.assertEqual(first.wait(timeout=5), 0)
                    self.assertTrue(resources.try_lock(main))
                    entry.close()
                    waiting_on(self.lock)
                    main.close()
                    self.assertEqual(new.communicate(timeout=5)[0].strip(), 'ran')
                    self.assertEqual(new.returncode, 0)
                finally:
                    if new.poll() is None:
                        new.terminate()

    def test_timeout_and_invalid_holders(self):
        # Advance the copied gate's clock instead of waiting for 40 minutes.
        self.helper.write_text('import time\nnow = 0\ntime.monotonic = lambda: now\n'
                               'def advance(seconds):\n    global now\n    now += seconds\n'
                               'time.sleep = advance\n' + self.helper.read_text())
        with subprocess.Popen([sys.executable, '-c', 'pass']) as stale:
            stale.wait()
        with resources.lock_file(self.lock) as main:
            self.assertTrue(resources.try_lock(main))
            for holder in ('', str(stale.pid), 'bad', '0', '-1', '9999999999'):
                with self.subTest(holder=holder):
                    result = self.run_command('print("ran")', NILS_CLI_UPGRADE_LOCK_HOLDER=holder)
                    self.assertEqual(result.returncode, 75, result.stderr)
                    self.assertEqual(result.stdout, '')
                    self.assertIn('2400', result.stderr)
                    self.assertIn('timed out', result.stderr)
                    self.assertGreaterEqual(result.stderr.count('waiting'), 40)

    def test_waits_share_one_deadline(self):
        now = 0
        with resources.lock_file(self.entry) as entry, resources.lock_file(self.lock) as main:
            self.assertTrue(resources.try_lock(entry))
            self.assertTrue(resources.try_lock(main))

            def advance(seconds):
                nonlocal now
                now += seconds
                if now >= 1200:
                    entry.close()
                self.assertLessEqual(now, 2400)

            with patch.dict(os.environ, self.env, clear=True), \
                 patch.object(resources.time, 'monotonic', lambda: now), \
                 patch.object(resources.time, 'sleep', advance), contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaisesRegex(TimeoutError, 'timed out'):
                    resources.run_gate(['true'], False)
            self.assertEqual(now, 2400)

    def test_foreground_retains_lock_after_supervisor_kill(self):
        with self.running_gate() as supervisor, resources.lock_file(self.lock) as main:
            supervisor.kill()
            supervisor.wait(timeout=5)
            self.assertFalse(resources.try_lock(main))
            supervisor.stdin.close()
            self.assertTrue(wait_until(lambda: resources.try_lock(main)))

    def test_background_process_outliving_the_gate_does_not_retain_the_lock(self):
        # The Linux admission branch: a copied helper selects that runtime and
        # fakes the systemd tools, just as the macOS fixtures fake
        # sys.platform. The workload leaves a background child holding every
        # descriptor it inherited; once the gate has ended, the main upgrade
        # lock must be free while that child still runs. The macOS branch is
        # covered by test_mac_background_helper_does_not_retain_gate_slot.
        fake_run = self.root / 'fake-systemd-run'
        fake_run.write_text('#!/usr/bin/env python3\n'
                            'import os, sys\n'
                            'arguments = sys.argv[1:]\n'
                            'command = arguments[arguments.index("--") + 1:]\n'
                            'os.execv(command[0], command)\n')
        fake_run.chmod(0o755)
        fake_ctl = self.root / 'fake-systemctl'
        fake_ctl.write_text('#!/bin/sh\nexit 0\n')
        fake_ctl.chmod(0o755)
        helper = self.root / 'gate-resources-linux.py'
        marker = "if __name__ == '__main__':"
        overrides = (f'SYSTEMD_RUN = {str(fake_run)!r}\n'
                     f'SYSTEMCTL = {str(fake_ctl)!r}\n'
                     'validate_systemd = lambda: None\n'
                     'available_memory = lambda: 64 * GIB\n'
                     'total_memory = lambda: 64 * GIB\n'
                     'THROTTLE_POLL_SECONDS = 0.05\n')
        source = (ROOT / 'scripts/ci/gate-resources.py').read_text()
        helper.write_text('import sys\nsys.platform = "linux"\n' + source.replace(marker, overrides + marker))
        pid_file = self.root / 'background.pid'
        foreground = (
            'import subprocess, sys; from pathlib import Path; '
            'child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"], '
            'close_fds=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); '
            'Path(sys.argv[1]).write_text(str(child.pid))')
        try:
            result = subprocess.run([sys.executable, str(helper), '--', sys.executable,
                                     '-c', foreground, str(pid_file)], env=self.env,
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(process_running(int(pid_file.read_text())),
                            'background helper did not outlive the gate')
            with resources.lock_file(self.lock) as main:
                self.assertTrue(resources.try_lock(main), 'background helper holds the upgrade lock')
        finally:
            if pid_file.exists():
                try:
                    os.kill(int(pid_file.read_text()), signal.SIGTERM)
                except ProcessLookupError:
                    pass


class GateIntegration(unittest.TestCase):
    def make_repository(self, root):
        ci = root / 'scripts/ci'
        ci.mkdir(parents=True)
        (ci / 'lib').mkdir()
        for name in ('nils-cli-checks-entrypoint.sh', 'nils-cli-local-fast.sh', 'test-env.sh', 'sccache-warmup.sh',
                     'test-shell-portability-audit.py', 'fixture-isolation-audit.py'):
            shutil.copy(ROOT / 'scripts/ci' / name, ci / name)
        (ci / 'test-shell-portability-allowlist.json').write_text('[]\n')
        (ci / 'fixture-isolation-allowlist.tsv').write_text('')
        for name in ('doc_classify.py', 'sibling_bins.py', 'cargo-target-dir.sh', 'target_guard.py',
                     'rust_file_size.py'):
            shutil.copy(ROOT / 'scripts/ci/lib' / name, ci / 'lib' / name)
        (ci / 'nils-cli-verification.sh').write_text('touch "$DOCS_CALLED"\n')
        (ci / 'devlog-check.py').write_text('# Devlog policy is tested separately.\n')
        (ci / 'gate-resources.py').write_text(
            'import os, sys; from pathlib import Path; '
            'Path(os.environ["GATE_CALLED"]).write_text("called"); sys.exit(71)\n')
        subprocess.run(['git', 'init', '-q', str(root)], check=True)
        env = dict(os.environ, NILS_CLI_GATE_ACTIVE='0',
                   GATE_CALLED=str(root / 'gate-called'), DOCS_CALLED=str(root / 'docs-called'))
        # A nested fixture run writes its lane name to $NILS_CLI_GATE_PROGRESS
        # (local-fast run()); a fixture must never touch the caller's live
        # gate progress file when this suite itself runs inside a gate.
        env.pop('NILS_CLI_GATE_PROGRESS', None)
        return env

    def test_upgrade_timeout_reaches_each_gate_caller(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env = self.make_repository(root)
            ci = root / 'scripts/ci'
            shutil.copy(ROOT / 'scripts/ci/nils-cli-verification.sh', ci)
            env['NILS_CLI_GATE_UPGRADE_LOCK'] = str(root / 'upgrade')
            binaries = root / 'bin'
            binaries.mkdir()
            for name in ('cargo', 'cargo-nextest', 'node', 'npx', 'rg', 'zsh'):
                tool = binaries / name
                tool.write_text('#!/bin/sh\necho \'{"packages":[],"workspace_members":[],'
                                '"resolve":{"nodes":[]}}\'\n')
                tool.chmod(0o755)
            env.update(PATH=str(binaries) + os.pathsep + env['PATH'], NILS_CLI_TEST_RUNNER='nextest')
            changed = ['--changed-file', 'Cargo.toml']
            for status in (75, 2):
                (ci / 'gate-resources.py').write_text(f'raise SystemExit({status})\n')
                for script, args in [('verification', []), ('checks-entrypoint', []),
                                     ('local-fast', changed), ('checks-entrypoint', ['--local-fast', *changed])]:
                    with self.subTest(script=script, args=args, status=status):
                        result = subprocess.run(['bash', f'scripts/ci/nils-cli-{script}.sh', *args],
                                                cwd=root, env=env, capture_output=True, text=True, timeout=10)
                        self.assertEqual(result.returncode, status, result.stderr)

    def test_local_fast_noncode_modes_and_usage_error_bypass_admission(self):
        cases = [(['--changed-file', 'README.md'], 0, 'docs-only'),
                 (['--changed-file', ''], 0, 'none'),
                 (['--with-coverage'], 2, None)]
        for arguments, expected, mode in cases:
            with self.subTest(arguments=arguments), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                env = self.make_repository(root)
                result = subprocess.run(
                    ['bash', 'scripts/ci/nils-cli-checks-entrypoint.sh', '--local-fast', *arguments],
                    cwd=root, env=env, capture_output=True, text=True, timeout=5)
                self.assertEqual(result.returncode, expected, result.stderr)
                self.assertFalse((root / 'gate-called').exists(), 'noncode mode tried admission')
                if mode:
                    self.assertIn(f'LOCAL_FAST_MODE={mode}', result.stdout)
                if mode == 'docs-only':
                    self.assertTrue((root / 'docs-called').exists())

    def test_fixture_runs_do_not_write_the_callers_gate_progress_file(self):
        # A suite running inside a gate holds the live holder's progress file
        # in NILS_CLI_GATE_PROGRESS, and local-fast run() writes its lane name
        # there for every check. A nested fixture run must never overwrite it.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            progress = root / 'outer.progress'
            progress.write_text('lane outer\n')
            os.environ['NILS_CLI_GATE_PROGRESS'] = str(progress)
            self.addCleanup(os.environ.pop, 'NILS_CLI_GATE_PROGRESS', None)
            env = self.make_repository(root)
            result = subprocess.run(
                ['bash', 'scripts/ci/nils-cli-checks-entrypoint.sh', '--local-fast',
                 '--changed-file', 'README.md'],
                cwd=root, env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((root / 'docs-called').exists(),
                            'fixture flow never reached its checks')
            self.assertEqual(progress.read_text(), 'lane outer\n',
                             'nested fixture run overwrote the caller gate progress file')

    def test_direct_code_gate_plans_once_without_temporary_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            env = self.make_repository(root)
            temporary = root / 'temporary'
            temporary.mkdir()
            binaries = root / 'bin'
            binaries.mkdir()
            cargo = binaries / 'cargo'
            cargo.write_text(
                '#!/usr/bin/env python3\nimport json, os; from pathlib import Path\n'
                'with Path(os.environ["METADATA_CALLS"]).open("a") as log: log.write("metadata\\n")\n'
                'packages = [{"id": name, "name": name, "manifest_path": '
                'str(Path.cwd()/f"crates/{name}/Cargo.toml"), "targets":[]} '
                'for name in ("example", "consumer")]\n'
                'print(json.dumps({"packages": packages, "workspace_members": ["example", "consumer"], '
                '"resolve": {"nodes": [{"id": "example", "deps": []}, '
                '{"id": "consumer", "deps": [{"pkg": "example"}]}]}}))\n')
            cargo.chmod(0o755)
            (root / 'scripts/ci/gate-resources.py').write_text(
                'import os, subprocess, sys; from pathlib import Path\n'
                'Path(os.environ["GATE_CALLED"]).write_text("called")\n'
                'env = dict(os.environ, NILS_CLI_GATE_ACTIVE="1")\n'
                'sys.exit(subprocess.call(sys.argv[2:] + ["--plan-only"], env=env))\n')
            env.update(PATH=str(binaries) + os.pathsep + env['PATH'], TMPDIR=str(temporary),
                       METADATA_CALLS=str(root / 'metadata-calls'))
            result = subprocess.run(
                ['bash', 'scripts/ci/nils-cli-local-fast.sh', '--changed-file', 'crates/example/src/lib.rs'],
                cwd=root, env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((root / 'gate-called').exists())
            self.assertEqual((root / 'metadata-calls').read_text().splitlines(), ['metadata'])
            self.assertEqual(result.stdout.count('LOCAL_FAST_MODE=packages'), 1)
            self.assertIn('LOCAL_FAST_PACKAGE=consumer', result.stdout)
            self.assertIn('LOCAL_FAST_PACKAGE_REASON=consumer: reverse dependency of example', result.stdout)
            self.assertFalse(list(temporary.glob('nils-cli-local-fast.*')))

    def test_second_gate_waits(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'scripts/ci').mkdir(parents=True)
            for name in ('nils-cli-checks-entrypoint.sh', 'test-env.sh', 'gate-resources.py',
                         'test-shell-portability-audit.py', 'fixture-isolation-audit.py'):
                source = ROOT / 'scripts/ci' / name
                if source.exists():
                    shutil.copy(source, root / 'scripts/ci' / name)
            (root / 'scripts/ci/test-shell-portability-allowlist.json').write_text('[]\n')
            (root / 'scripts/ci/fixture-isolation-allowlist.tsv').write_text('')
            (root / 'scripts/ci/lib').mkdir()
            shutil.copy(ROOT / 'scripts/ci/lib/rust_file_size.py', root / 'scripts/ci/lib')
            (root / 'scripts/ci/nils-cli-verification.sh').write_text(
                'touch "$STARTED/$LABEL"\n'
                'if [[ "$LABEL" == "first" ]]; then\n'
                '  while [[ ! -f "$STARTED/release" ]]; do sleep .02; done\n'
                'fi\n')
            subprocess.run(['git', 'init', '-q', str(root)], check=True)
            # Exercise real admission with the macOS no-op memory path. This
            # test-only copied helper selects that runtime; production detects
            # sys.platform and never consults a PATH-provided uname command.
            helper = root / 'scripts/ci/gate-resources.py'
            helper.write_text('import sys\nsys.platform = "darwin"\n' + helper.read_text())
            env = dict(os.environ, XDG_STATE_HOME=str(root / 'state'),
                       STARTED=str(root),
                       NILS_CLI_GATE_SLOTS='1',
                       NILS_CLI_GATE_TIMEOUT_SECONDS='5', NILS_CLI_GATE_ACTIVE='0',
                       NILS_CLI_RESOURCE_STATE_DIR=str(root / 'state/resources'))
            command = ['bash', 'scripts/ci/nils-cli-checks-entrypoint.sh', '--fixture',
                       'path --plan-only marker.rs']
            with subprocess.Popen(command, cwd=root, env=dict(env, LABEL='first'),
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as first:
                try:
                    self.assertTrue(wait_until(lambda: (root / 'first').exists()),
                                    'first gate never started')
                    with subprocess.Popen(command, cwd=root, env=dict(env, LABEL='second'),
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as second:
                        try:
                            tickets = lambda: list((root / 'state/resources').glob('queue-*.lock'))
                            self.assertTrue(wait_until(lambda: tickets() or (root / 'second').exists()))
                            self.assertFalse((root / 'second').exists(),
                                             'second gate started while first held the host slot')
                            self.assertTrue(tickets(), 'second caller never reached the queue')
                            (root / 'release').touch()
                            self.assertEqual(first.wait(timeout=5), 0)
                            self.assertEqual(second.wait(timeout=5), 0)
                            self.assertTrue((root / 'second').exists())
                        finally:
                            (root / 'release').touch()
                            if second.poll() is None:
                                second.terminate()
                finally:
                    (root / 'release').touch()
                    if first.poll() is None:
                        first.terminate()


def setUpModule():
    # Never use an operator's lock or inherit its nesting exemption in fixtures.
    os.environ.pop('NILS_CLI_GATE_UPGRADE_LOCK', None)
    os.environ.pop('NILS_CLI_UPGRADE_LOCK_HOLDER', None)


if __name__ == '__main__':
    unittest.main()
