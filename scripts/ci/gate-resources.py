#!/usr/bin/env python3
"""Host resource admission for repository checks (POSIX, Python standard library)."""
import contextlib
import datetime
import fcntl
import io
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import sys
import time
import uuid

GIB = 1024 ** 3
SYSTEMD_RUN = '/usr/bin/systemd-run'
SYSTEMCTL = '/usr/bin/systemctl'
SELF_CGROUP = Path('/proc/self/cgroup')
CGROUP_ROOT = Path('/sys/fs/cgroup')
# The kernel throttles a cgroup over memory.high instead of failing it; a build
# that cannot fit can then hold its gate slot for hours. Sustained over-high
# throttling with a high full-stall fraction ends with this exit code and a
# message naming the cap.
THROTTLE_STOP_EXIT = 124
# The worker watches its supervisor so a dead supervisor cannot leave the
# workload holding the gate slot; the stopped workload exits with this code.
SUPERVISOR_LOST_EXIT = 125
THROTTLE_POLL_SECONDS = 2
# The high counter alone is not a stall signal: memory.high charges page
# cache, so a progressing cache-bound build raises it too. A sustained
# over-high streak stops the workload only when its full memory stall
# fraction reaches this threshold; on real cgroups a progressing pass
# measured at most ~5% while a thrashing reference measured ~50% or more.
PSI_STALL_FRACTION = 0.2


def unavailable(reason):
    return {'status': 'unavailable', 'bytes': None, 'reason': reason}


def read_limit(path):
    try:
        value = path.read_text().strip()
    except FileNotFoundError:
        return unavailable('file_missing')
    except OSError:
        return unavailable('file_unreadable')
    except UnicodeError:
        return unavailable('invalid_value')
    if value == 'max':
        return {'status': 'unlimited', 'bytes': None}
    if not re.fullmatch(r'[0-9]+', value):
        return unavailable('invalid_value')
    return {'status': 'limited', 'bytes': int(value)}


def effective_limit(group, filename):
    local = read_limit(group / filename)
    observed = dict(local, limiting_ancestor_levels=0)
    ancestor = group
    levels = 0
    # Linux cgroup v2's global root has no resource limit files. A mounted
    # delegated root can have them and must participate in the observation.
    while ancestor != CGROUP_ROOT:
        ancestor = ancestor.parent
        levels += 1
        value = read_limit(ancestor / filename)
        if ancestor == CGROUP_ROOT and value.get('reason') == 'file_missing':
            break
        if value['status'] == 'unavailable':
            observed = dict(value, limiting_ancestor_levels=levels)
            break
        if observed['status'] != 'unavailable' and value['bytes'] is not None and (
                observed['bytes'] is None or value['bytes'] < observed['bytes']):
            observed = dict(value, limiting_ancestor_levels=levels)
    return dict(observed, local=local, file=filename)


def resource_receipt(linux):
    requested = {'memory_max_bytes': positive('NILS_CLI_GATE_MEMORY_MAX_GIB', 16, 1048576) * GIB,
                 'memory_swap_max_bytes': 0}
    reason, version, group = 'non_linux', None, None
    if linux:
        try:
            entries = SELF_CGROUP.read_text().splitlines()
            unified = [line[3:] for line in entries if line.startswith('0::')]
            legacy = any(re.fullmatch(r'[1-9][0-9]*:[^:]+:/.*', line) for line in entries)
            version = 2 if unified else 1 if legacy else None
            reason = 'cgroup_v1' if legacy else 'membership_invalid'
            if unified:
                relative = unified[0]
                if not relative.startswith('/') or '..' in relative.split('/'):
                    reason = 'invalid_cgroup_path'
                else:
                    group = CGROUP_ROOT / relative.lstrip('/')
        except FileNotFoundError:
            reason = 'membership_missing'
        except OSError:
            reason = 'membership_unreadable'
    effective = {}
    for name, filename in [('memory_max', 'memory.max'), ('memory_swap_max', 'memory.swap.max')]:
        effective[name] = effective_limit(group, filename) if group is not None else unavailable(reason)
    comparisons = [None if value['status'] == 'unavailable' else
                   value['bytes'] != requested[name + '_bytes'] for name, value in effective.items()]
    mismatch = True if True in comparisons else None if None in comparisons else False
    return {'schema_version': 'nils-cli.gate-resources.v1', 'requested': requested,
            'effective': effective, 'mismatch': mismatch, 'cgroup_version': version,
            'source': '/proc/self/cgroup', 'ancestor_scope': 'visible'}


def write_resource_receipt(linux):
    try:
        receipt = resource_receipt(linux)
        Path(os.environ['NILS_CLI_GATE_RECEIPT']).write_text(json.dumps(receipt, indent=2) + '\n')
        print('gate resource receipt: ' + json.dumps(receipt, sort_keys=True), file=sys.stderr, flush=True)
    except (OSError, ValueError) as error:
        # Observation must not prevent launch or replace a slice setup error.
        try:
            print(f'warning: gate resource receipt unavailable ({type(error).__name__})',
                  file=sys.stderr, flush=True)
        except (OSError, ValueError):
            # Do not retry a broken buffer at interpreter shutdown (exit 120).
            # Only silence this worker's Python diagnostics; preserve fd 2
            # for the workload, whose stderr behavior must remain unchanged.
            sys.stderr = io.StringIO()


def validate_systemd():
    for executable in (SYSTEMD_RUN, SYSTEMCTL):
        path = Path(executable)
        metadata = path.lstat()
        if (not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != 0 or
                metadata.st_mode & 0o022 or not os.access(path, os.X_OK)):
            raise RuntimeError('Linux gate requires trusted systemd user-scope tools')


def positive(name, default, maximum=86400):
    value = int(os.environ.get(name, default))
    if not 1 <= value <= maximum:
        raise ValueError(f'{name} must be between 1 and {maximum}')
    return value


def memory_bytes(field):
    for line in Path('/proc/meminfo').read_text().splitlines():
        if line.startswith(f'{field}:'):
            return int(line.split()[1]) * 1024
    raise RuntimeError(f'{field} is unavailable; cannot admit a gate safely')


def available_memory():
    return memory_bytes('MemAvailable')


def total_memory():
    return memory_bytes('MemTotal')


def runner_limit(cpus, memory):
    return max(1, min(2, cpus // 4, memory // (4 * GIB)))


def state_directory():
    root = Path(os.environ.get('XDG_STATE_HOME', Path.home() / '.local/state'))
    directory = Path(os.environ['NILS_CLI_RESOURCE_STATE_DIR']) if 'NILS_CLI_RESOURCE_STATE_DIR' in os.environ else root / 'nils-cli' / 'resources'
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    return directory


def lock_file(path):
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    return os.fdopen(fd, 'r+')


def try_lock(file):
    try:
        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except BlockingIOError:
        return False


def steady_ns():
    """Reading from the host-shared steady clock.

    time.monotonic_ns() has a per-interpreter origin on macOS (Python 3.9
    starts near zero), but CLOCK_MONOTONIC is shared by every process on the
    host, so elapsed time measured against a recorded reading survives both
    interpreter changes and wall-clock steps. Fall back to monotonic_ns()
    where CLOCK_MONOTONIC is unavailable.
    """
    try:
        return time.clock_gettime_ns(time.CLOCK_MONOTONIC)
    except (AttributeError, ValueError, OSError):
        return time.monotonic_ns()


def write_owner(file, slice_name=None, priority='normal', **details):
    file.seek(0)
    file.truncate()
    json.dump({**details, 'pid': os.getpid(), 'slice': slice_name, 'priority': priority, 'steady_ns': steady_ns(),
               'since': datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds')}, file)
    file.flush()


def slice_quiescent(unit):
    if not re.fullmatch(r'nilsgate[0-9a-f]{32}\.slice', unit):
        raise ValueError('invalid gate slice in slot metadata')
    output = subprocess.check_output([SYSTEMCTL, '--user', 'show', unit,
        '--property=LoadState', '--property=ActiveState', '--property=ControlGroup',
        '--property=Job'], text=True, timeout=2)
    properties = dict(line.split('=', 1) for line in output.splitlines() if '=' in line)
    if properties.get('Job') not in ('', '0'):
        return False
    if properties.get('LoadState') == 'not-found':
        return True
    if properties.get('ActiveState') not in ('inactive', 'failed'):
        return False
    group = properties.get('ControlGroup', '')
    if not group:
        return True
    if not group.startswith('/') or '..' in group.split('/'):
        raise ValueError('invalid gate cgroup identity')
    events = Path('/sys/fs/cgroup') / group.lstrip('/') / 'cgroup.events'
    try:
        return 'populated 0' in events.read_text().splitlines()
    except FileNotFoundError:
        return True


def active_cgroup(unit, *, require_id=False):
    output = subprocess.check_output([SYSTEMCTL, '--user', 'show', unit,
        '--property=Id', '--property=LoadState', '--property=ActiveState',
        '--property=ControlGroup', '--property=Job'], text=True, timeout=2)
    properties = dict(line.split('=', 1) for line in output.splitlines() if '=' in line)
    group = properties.get('ControlGroup', '')
    if (properties.get('LoadState') != 'loaded' or properties.get('ActiveState') != 'active'
            or properties.get('Job') not in ('', '0') or not group.startswith('/')
            or '..' in group.split('/') or group.split('/')[-1] != unit
            or (require_id and properties.get('Id') != unit)):
        return None
    return group


def empty_cgroup_descendant_count(group):
    path = CGROUP_ROOT / group.lstrip('/')
    try:
        if (path / 'cgroup.procs').read_text().strip():
            return None
        counts = [line for line in (path / 'cgroup.stat').read_text().splitlines()
                  if line.startswith('nr_descendants ')]
        if len(counts) != 1 or not re.fullmatch(r'nr_descendants (0|[1-9][0-9]*)', counts[0]):
            return None
        # cgroup.events reports population recursively, including PID-less slices.
        if 'populated 0' in (path / 'cgroup.events').read_text().splitlines():
            return int(counts[0].split()[1])
    except (OSError, UnicodeError):
        pass
    return None


def cgroup_descendants(group):
    def fail_walk(error):
        raise error

    path = CGROUP_ROOT / group.lstrip('/')
    try:
        return ['/' + (Path(parent) / name).relative_to(CGROUP_ROOT).as_posix()
                for parent, dirs, _ in os.walk(path, topdown=False, onerror=fail_walk)
                for name in sorted(dirs)]
    except OSError:
        return []


def holder_gone(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    except OSError:
        pass
    return False


def reap_stale_slice(owner):
    unit = owner.get('slice')
    pid = owner.get('pid')
    if not isinstance(unit, str) or not re.fullmatch(r'nilsgate[0-9a-f]{32}\.slice', unit):
        return False
    if type(pid) is not int or pid <= 0 or not holder_gone(pid):
        return False

    group = active_cgroup(unit)
    if group is None:
        return False
    count = empty_cgroup_descendant_count(group)
    if count is None:
        return False

    def same_abandoned_slice():
        return holder_gone(pid) and active_cgroup(unit) == group

    def matches_descendant(child, child_group):
        return (re.fullmatch(r'[A-Za-z0-9_:.@\\][A-Za-z0-9_:.@\\-]*\.(scope|slice)', child)
                and active_cgroup(child, require_id=True) == child_group)

    if count:
        descendants = [(path.rsplit('/', 1)[1], path) for path in cgroup_descendants(group)]
        if len(descendants) != count or not all(
                matches_descendant(child, path) for child, path in descendants):
            return False
        for child, path in descendants:
            if (not same_abandoned_slice() or not matches_descendant(child, path)
                    or empty_cgroup_descendant_count(path) != 0
                    or empty_cgroup_descendant_count(group) != count):
                return False
            subprocess.run([SYSTEMCTL, '--user', 'stop', child], check=True, timeout=30)
            count -= 1

    if not same_abandoned_slice() or empty_cgroup_descendant_count(group) != 0:
        return False
    subprocess.run([SYSTEMCTL, '--user', 'stop', unit], check=True, timeout=30)
    return slice_quiescent(unit)


def running_test(runner):
    # Only waiters sample the runner's children. Never display the command line.
    try:
        children = subprocess.check_output(['pgrep', '-P', runner], text=True,
                                           stderr=subprocess.DEVNULL, timeout=.5).split()
        commands = subprocess.check_output(['ps', '-ww', '-o', 'args=', '-p', ','.join(children)],
                                           text=True, stderr=subprocess.DEVNULL, timeout=.5)
        match = re.search(r' --exact ([\w:.-]+)(?:\s|$)', commands)
        if match:
            return match[1]
    except (OSError, ValueError, subprocess.SubprocessError):
        pass  # Between tests, or the process has already exited.
    return 'unknown'


def holder_progress(directory, owner):
    unknown = 'progress unknown'
    name = owner.get('progress')
    if not isinstance(name, str) or not re.fullmatch(r'gate-[0-9a-f]{32}\.progress', name):
        return unknown
    try:
        path = directory / name
        if not stat.S_ISREG(path.lstat().st_mode):
            return unknown
        with path.open('rb') as file:
            data = file.read(256).decode('ascii')
            age = max(0, int(time.time() - os.fstat(file.fileno()).st_mtime))
        match = re.fullmatch(r'nextest (\d+) (\d+) ([1-9]\d*)\n', data)
        if match and int(match[1]) <= int(match[2]):
            lane = f'nextest {match[1]}/{match[2]}'
            if match[1] != match[2]:
                lane += f' running={running_test(match[3])}'
        elif re.fullmatch(r'lane [\w.-]+\n', data):
            lane = data[5:-1]
        else:
            return unknown
        return f'lane={lane} changed={age}s ago'
    except (OSError, ValueError):
        return unknown


def ticket_stamp(path):
    parts = path.name.split('-')
    try:
        return int(parts[2] if parts[1] == '0' else parts[1])
    except (IndexError, ValueError):
        return None


def ticket_arrival_ns(path):
    """Arrival-order key shared by current and previous-version tickets.

    Current stamps come from a strictly increasing high-water mark allocated
    under admission.lock, so they order by publication. A stamp below 10**18
    nanoseconds cannot be a wall-clock stamp for a live ticket (it predates
    2001), so it came from a previous version, which stamped tickets with the
    process-local monotonic clock; such stamps carry no order, but the ticket
    file's modification time does, because every writer creates its ticket
    while holding admission.lock and nothing modifies it afterwards. The
    stamp is the fallback when the file cannot be stat'ed.
    """
    stamp = ticket_stamp(path)
    if stamp is not None and stamp >= 10**18:
        return stamp
    try:
        return path.stat().st_mtime_ns
    except OSError:
        return stamp or 0


def ticket_age_seconds(path, owner):
    """Waiting time for a ticket, from the host-shared steady clock.

    Tickets record a CLOCK_MONOTONIC reading in their owner record when they
    are created, so age survives wall-clock steps. Tickets without that field
    (written by a previous version, or fabricated) fall back to the shared
    wall clock: their stamp when it is a wall-clock stamp, otherwise the
    ticket file's modification time, which every writer records under
    admission.lock. An owner record's ISO arrival time is the last resort for
    a file whose metadata cannot be read.
    """
    steady = owner.get('steady_ns') if isinstance(owner, dict) else None
    if isinstance(steady, int):
        return max(0, (steady_ns() - steady) // 10**9)
    stamp = ticket_stamp(path)
    if stamp is not None and stamp >= 10**18:
        return max(0, (time.time_ns() - stamp) // 10**9)
    try:
        arrival = path.stat().st_mtime_ns
    except OSError:
        arrival = None
    if arrival is not None:
        return max(0, (time.time_ns() - arrival) // 10**9)
    since = owner.get('since') if isinstance(owner, dict) else None
    if isinstance(since, str):
        try:
            return max(0, int((datetime.datetime.now(datetime.timezone.utc) -
                               datetime.datetime.fromisoformat(since)).total_seconds()))
        except ValueError:
            pass
    return 0


class GateSemaphore:
    """Urgent before normal, FIFO within each; kernel locks prove ownership."""
    def __init__(self, directory, slots, quiescent=slice_quiescent):
        self.directory = directory
        self.slots = slots
        self.slot = None
        self.progress = directory / f'gate-{uuid.uuid4().hex}.progress'
        self.quiescent = quiescent

    def max_live_stamp(self):
        # Caller holds admission.lock, so no ticket is mid-publication.
        best = 0
        for path in self.directory.glob('queue-*.lock'):
            stamp = ticket_stamp(path)
            if stamp is not None and stamp > best:
                best = stamp
        return best

    def next_stamp(self):
        # Caller holds admission.lock. Wall-clock readings can step backwards
        # or repeat, so a new ticket takes the larger of the wall clock and
        # the previous stamp plus one, persisted in stamp-high-water.
        # Publication is serialized, so stamps strictly increase in
        # publication order. The replacement is written to a temporary file,
        # synced and renamed over the counter, so an interrupted update
        # leaves the previous value intact; a counter that cannot be read
        # (missing, empty or corrupt) falls back to the largest stamp still
        # live in the queue rather than restarting from zero.
        path = self.directory / 'stamp-high-water'
        try:
            with path.open() as counter:
                last = int(counter.read().strip())
        except (OSError, ValueError):
            last = self.max_live_stamp()
        stamp = max(time.time_ns(), last + 1)
        temporary = self.directory / f'.stamp-high-water.{os.getpid()}.{uuid.uuid4().hex}.tmp'
        with temporary.open('w') as counter:
            counter.write(f'{stamp}\n')
            counter.flush()
            os.fsync(counter.fileno())
        os.replace(temporary, path)
        try:
            directory_fd = os.open(self.directory, os.O_RDONLY)
            try:
                os.fsync(directory_fd)
            finally:
                os.close(directory_fd)
        except OSError:
            pass
        return stamp

    def queued(self):
        # Caller holds admission.lock, fencing ticket publication and scans.
        tickets = []
        for path in self.directory.glob('queue-*.lock'):
            with lock_file(path) as queued:
                if try_lock(queued):
                    path.unlink(missing_ok=True)  # crashed waiter
                    continue
                try:
                    owner = json.load(queued)
                except ValueError:
                    owner = {}
                if not isinstance(owner, dict):
                    owner = {}
                tickets.append((path, owner))
        return sorted(tickets, key=lambda item: (
            item[1].get('priority') != 'urgent', ticket_arrival_ns(item[0]),
            item[0].name))

    def holders(self):
        holders = []
        for index in range(self.slots):
            with lock_file(self.directory / f'gate-{index}.lock') as file:
                free = try_lock(file)
                try:
                    owner = json.load(file)
                    if free and (not owner.get('slice') or self.quiescent(owner['slice'])):
                        continue
                    holders.append(f'pid={int(owner["pid"])} since={owner["since"]} '
                                   f'priority={owner.get("priority", "normal")} '
                                   f'worktree={owner.get("worktree", "unknown")} '
                                   f'{holder_progress(self.directory, owner)}')
                except (ValueError, KeyError):
                    if free:
                        continue
                    holders.append('holder metadata pending')
        output = ', '.join(holders) or 'none (waiting for memory or earlier queued caller)'
        with lock_file(self.directory / 'admission.lock') as admission:
            fcntl.flock(admission, fcntl.LOCK_EX)
            for path, owner in self.queued():
                age = ticket_age_seconds(path, owner)
                output += (f'; queued pid={owner.get("pid", "unknown")} age={age}s '
                           f'priority={owner.get("priority", "normal")}')
        return output

    def acquire(self, timeout, ready=lambda: True, slice_name=None, priority='normal'):
        if priority not in ('normal', 'urgent'):
            raise ValueError('NILS_CLI_GATE_PRIORITY must be normal or urgent')
        deadline = time.monotonic() + timeout
        # Publish only while scanners are fenced: an unlocked visible ticket
        # would otherwise look like a crashed waiter.
        with lock_file(self.directory / 'admission.lock') as admission:
            fcntl.flock(admission, fcntl.LOCK_EX)
            # '-' sorts before digits: previous lexical scanners also put
            # queue-0-<timestamp> urgent tickets before queue-<timestamp>.
            # Stamp from the shared wall clock (available since Python 3.7,
            # so Python 3.9 and newer interpreters stamp one timeline), via
            # the strictly increasing high-water mark in next_stamp().
            # monotonic_ns() has a per-interpreter origin on macOS and the
            # raw wall clock can step, either of which would let a later
            # caller sort ahead of an earlier one.
            prefix = 'queue-0' if priority == 'urgent' else 'queue'
            ticket_path = self.directory / f'{prefix}-{self.next_stamp():020d}-{uuid.uuid4().hex}.lock'
            ticket = lock_file(ticket_path)
            fcntl.flock(ticket, fcntl.LOCK_EX)
            write_owner(ticket, priority=priority)
        last_notice = 0
        try:
            while True:
                with lock_file(self.directory / 'admission.lock') as admission:
                    fcntl.flock(admission, fcntl.LOCK_EX)
                    first = self.queued()[0][0]
                    if first == ticket_path and ready():
                        for index in range(self.slots):
                            slot = lock_file(self.directory / f'gate-{index}.lock')
                            if try_lock(slot):
                                previous = slot.read()
                                try:
                                    owner = json.loads(previous) if previous else {}
                                except ValueError:
                                    owner = {}  # interrupted write before any scope launch
                                if not isinstance(owner, dict):
                                    owner = {}
                                if (owner.get('slice') and not self.quiescent(owner['slice'])
                                        and not reap_stale_slice(owner)):
                                    slot.close()
                                    continue  # crashed supervisor; scope/services still draining
                                self.slot = slot
                                write_owner(slot, slice_name, priority,
                                            worktree=Path.cwd().name, progress=self.progress.name)
                                return self
                            slot.close()
                now = time.monotonic()
                if now >= deadline:
                    raise RuntimeError(f'gate queue timed out after {timeout}s; increase '
                                       f'NILS_CLI_GATE_TIMEOUT_SECONDS to wait longer; holders: {self.holders()}')
                elif now - last_notice >= 5:
                    print(f'gate still queued; holders: {self.holders()}', file=sys.stderr, flush=True)
                    last_notice = now
                time.sleep(.1)
        finally:
            ticket_path.unlink(missing_ok=True)
            ticket.close()

    def close(self):
        if self.slot is not None:
            with contextlib.suppress(OSError):
                self.progress.unlink(missing_ok=True)
            self.slot.close()
            self.slot = None


def scope_command(command, slice_name, high, maximum):
    return [SYSTEMD_RUN, '--user', '--scope', '--quiet',
            f'--slice={slice_name}', f'--property=MemoryHigh={high}G',
            f'--property=MemoryMax={maximum}G', '--property=MemorySwapMax=0',
            '--property=OOMPolicy=kill', '--', *command]


def slice_command(slice_name, high, maximum):
    # Services started through the user manager are siblings of the scope.
    # A cap on their shared slice accounts for both services and scope.
    return [SYSTEMCTL, '--user', 'set-property', '--runtime', slice_name,
            f'MemoryHigh={high}G', f'MemoryMax={maximum}G',
            'MemorySwapMax=0']


def stop_process_group(worker):
    try:
        os.killpg(worker.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        worker.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass
    finally:
        # The leader may have exited while a descendant ignores SIGTERM.
        try:
            os.killpg(worker.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        worker.wait()


def memory_high_events(directory):
    """Count of over-high throttle events for one gate cgroup; None when unobservable."""
    try:
        lines = (directory / 'memory.events').read_text().splitlines()
    except (OSError, UnicodeError):
        return None
    for line in lines:
        fields = line.split()
        if fields[:1] == ['high']:
            try:
                return int(fields[1])
            except (IndexError, ValueError):
                return None
    return None


def psi_full_total(directory):
    """Total microseconds of full memory stall for one cgroup; None when unobservable."""
    try:
        lines = (directory / 'memory.pressure').read_text().splitlines()
    except (OSError, UnicodeError):
        return None
    for line in lines:
        fields = line.split()
        if fields[:1] == ['full']:
            for token in fields[1:]:
                if token.startswith('total='):
                    try:
                        return int(token[6:])
                    except ValueError:
                        return None
    return None


def throttle_watch_directories():
    """The executing cgroup and its parent slice; both carry the gate's MemoryHigh cap."""
    try:
        entries = SELF_CGROUP.read_text().splitlines()
    except OSError:
        return []
    unified = [line[3:] for line in entries if line.startswith('0::')]
    if not unified:
        return []
    relative = unified[0]
    if not relative.startswith('/') or '..' in relative.split('/'):
        return []
    directory = CGROUP_ROOT / relative.lstrip('/')
    parent = directory.parent
    if parent == directory or parent == CGROUP_ROOT:
        return [directory]
    return [directory, parent]


def memory_stall(samples, throttle_seconds, now):
    """Whether the trailing over-high window shows no progress, and its fraction.

    `samples` are (timestamp, stalls-by-directory) pairs for the current
    streak, oldest first. The measured window is the trailing
    `throttle_seconds` of the streak, clamped to its start, so a long
    progressing streak cannot dilute a sudden thrash. Returns
    (stalled, fraction): the largest full-stall share of wall time across
    directories with an observable pressure file. When no pressure file is
    observable the monitor stays passive: the counter alone cannot separate
    a progressing cache-bound build from thrashing, so kernels without PSI
    keep the previous run-to-completion behaviour instead of a false stop.
    """
    if not samples:
        return False, None
    window_start = max(samples[0][0], now - throttle_seconds)
    window = [sample for sample in samples if sample[0] >= window_start]
    fractions = []
    if len(window) >= 2:
        baseline = window[0][1]
        current = window[-1][1]
        duration_seconds = window[-1][0] - window[0][0]
        for path, base in baseline.items():
            value = current.get(path)
            if base is None or value is None:
                continue
            fractions.append(max(0, value - base) / duration_seconds / 1e6)
    if not fractions:
        return False, None
    fraction = max(fractions)
    return fraction >= PSI_STALL_FRACTION, fraction


def poll_pause(seconds):
    """Sleep between throttle samples.

    A seam the test suite replaces to interrupt the monitor loop: keeping
    the shared time module out of the patch path leaves the sleep that
    subprocess wait polling uses untouched on every Python version.
    """
    time.sleep(seconds)


def run_workload(command, directories, throttle_seconds, high_gib, poll_seconds=None):
    """Run the workload in its own process group and stop it on sustained throttling.

    Sampling the high event counters turns over-high throttling that persists
    for throttle_seconds into a fast named failure instead of an indefinite
    stall. The counter alone is not a stall signal - page-cache charging
    raises it for a progressing cache-bound build too - so a sustained streak
    only stops the workload when the full memory stall fraction over the
    trailing throttle_seconds window reaches PSI_STALL_FRACTION, which keeps
    a long progressing streak from diluting a sudden thrash. A quiet window
    resets the streak; unobservable counters or an unobservable pressure file
    stay passive. Any exit from this function stops a still-running workload:
    an orphaned workload keeps its gate slice busy after the slot is released.
    """
    poll_seconds = THROTTLE_POLL_SECONDS if poll_seconds is None else poll_seconds
    supervisor = int(os.environ['NILS_CLI_GATE_SUPERVISOR_PID'])
    worker = subprocess.Popen(command, start_new_session=True)
    try:
        counts = {path: memory_high_events(path) for path in directories}
        throttled_since = None
        stall_samples = []
        while worker.poll() is None:
            try:
                os.kill(supervisor, 0)
            except ProcessLookupError:
                stop_process_group(worker)
                print(f'error: gate stopped: the gate supervisor died while the workload was '
                      f'running; the workload process group was stopped to release the gate; '
                      f'exit code {SUPERVISOR_LOST_EXIT}', file=sys.stderr, flush=True)
                return SUPERVISOR_LOST_EXIT
            poll_pause(poll_seconds)
            current = {path: memory_high_events(path) for path in directories}
            current_stalls = {path: psi_full_total(path) for path in directories}
            timestamp = time.monotonic()
            if any(previous is not None and value is not None and value > previous
                   for previous, value in zip(counts.values(), current.values())):
                if throttled_since is None:
                    throttled_since = timestamp
                    stall_samples = []
                stall_samples.append((timestamp, current_stalls))
                sustained = timestamp - throttled_since >= throttle_seconds
            else:
                throttled_since = None
                stall_samples = []
                sustained = False
            counts = current
            if sustained and worker.poll() is None:
                stalled, fraction = memory_stall(stall_samples, throttle_seconds,
                                                 timestamp)
                if stalled:
                    stop_process_group(worker)
                    note = f' with a {fraction:.0%} memory stall fraction'
                    print(f'error: gate stopped: workload throttled over memory.high={high_gib}GiB'
                          f'{note} for at least {throttle_seconds}s; exit code {THROTTLE_STOP_EXIT};'
                          f' raise NILS_CLI_GATE_MEMORY_HIGH_GIB to fit the build, or raise '
                          f'NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS to tolerate longer throttling',
                          file=sys.stderr, flush=True)
                    return THROTTLE_STOP_EXIT
        return worker.wait()
    finally:
        if worker.poll() is None:
            stop_process_group(worker)


def run_gate(command, linux):
    maximum = positive('NILS_CLI_GATE_MEMORY_MAX_GIB', 16, 1048576)
    high = positive('NILS_CLI_GATE_MEMORY_HIGH_GIB', max(1, maximum * 3 // 4), maximum)
    minimum = positive('NILS_CLI_GATE_MIN_AVAILABLE_GIB', 20, 1048576)
    timeout = positive('NILS_CLI_GATE_TIMEOUT_SECONDS', 3600)
    slots = positive('NILS_CLI_GATE_SLOTS', 1, 64)
    # The inner worker re-reads this after admission; reject bad values before queueing.
    positive('NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS', 300)
    priority = os.environ.get('NILS_CLI_GATE_PRIORITY', 'normal')
    if priority not in ('normal', 'urgent'):
        raise ValueError('NILS_CLI_GATE_PRIORITY must be normal or urgent')
    threads = positive('NILS_CLI_RUNNER_MAX', runner_limit(os.cpu_count() or 1,
                       available_memory() if linux else 8 * GIB), 64)
    if linux and threads == 1 and os.environ.get('NILS_CLI_CONTAINED_RUNNER_ACTIVE') == '1':
        raise RuntimeError('a complete gate inside a contained runner requires NILS_CLI_RUNNER_MAX>=2')
    if linux and minimum * GIB > total_memory():
        raise RuntimeError('NILS_CLI_GATE_MIN_AVAILABLE_GIB exceeds host memory capacity; '
                           'lower the admission floor and memory caps for a smaller dedicated host')
    jobs = min(threads, positive('CARGO_BUILD_JOBS', 1, 64))
    # Respect more restrictive caller test settings, and bound both runners.
    nextest = positive('NEXTEST_TEST_THREADS', threads, 1048576)
    rust = positive('RUST_TEST_THREADS', threads, 1048576)
    os.environ.update(NILS_CLI_RESOURCE_STATE_DIR=str(state_directory()),
                      NILS_CLI_RUNNER_MAX=str(threads), CARGO_BUILD_JOBS=str(jobs),
                      NEXTEST_TEST_THREADS=str(min(threads, nextest)),
                      RUST_TEST_THREADS=str(min(threads, rust)))
    ready = (lambda: available_memory() >= minimum * GIB) if linux else (lambda: True)
    slice_name = f'nilsgate{uuid.uuid4().hex}.slice' if linux else None
    with contextlib.closing(GateSemaphore(state_directory(), slots).acquire(
            timeout, ready, slice_name, priority)) as lease:
        print(f'gate admitted: slots={slots} priority={priority} runners={threads} build_jobs={jobs} '
              f'memory_high={high}GiB memory_max={maximum}GiB', file=sys.stderr, flush=True)
        os.environ['NILS_CLI_GATE_ACTIVE'] = '1'
        os.environ['NILS_CLI_GATE_PROGRESS'] = str(lease.progress.absolute())
        os.environ['NILS_CLI_GATE_SUPERVISOR_PID'] = str(os.getpid())
        os.environ['NILS_CLI_GATE_RECEIPT'] = str(state_directory() / f'gate-{uuid.uuid4().hex}.json')
        worker = [sys.executable, str(Path(__file__).resolve()), '--inside', '--', *command]
        if not linux:
            print('gate: memory cgroup cap is a no-op on macOS; admission and concurrency limits remain active',
                  file=sys.stderr)
            # Retain crash ownership in the foreground worker only. Its child
            # command closes unrelated FDs before background helpers can fork.
            foreground = subprocess.Popen(worker, start_new_session=True,
                                          pass_fds=(lease.slot.fileno(),))
            try:
                return foreground.wait()
            except BaseException:
                # Retain admission while stopping every process in this gate.
                stop_process_group(foreground)
                raise
        os.environ['NILS_CLI_GATE_SLICE'] = slice_name
        scoped = scope_command(worker, slice_name, high, maximum)
        try:
            return subprocess.call(scoped, pass_fds=(lease.slot.fileno(),))
        finally:
            # Keep admission through cleanup, including services outside the scope.
            subprocess.run([SYSTEMCTL, '--user', 'stop', slice_name], check=True, timeout=30)


def main(arguments):
    inside = arguments[0:1] == ['--inside']
    if inside:
        arguments = arguments[1:]
    if arguments[0:1] != ['--'] or len(arguments) < 2:
        raise ValueError('usage: gate-resources.py [--inside] -- command [args...]')
    command = arguments[1:]
    if inside:
        # A late scope launch after supervisor death must not start a workload.
        os.kill(int(os.environ['NILS_CLI_GATE_SUPERVISOR_PID']), 0)
        high = None
        throttle = None
        try:
            if sys.platform == 'linux':
                maximum = positive('NILS_CLI_GATE_MEMORY_MAX_GIB', 16, 1048576)
                high = positive('NILS_CLI_GATE_MEMORY_HIGH_GIB', max(1, maximum * 3 // 4), maximum)
                throttle = positive('NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS', 300)
                subprocess.run(slice_command(os.environ['NILS_CLI_GATE_SLICE'], high, maximum),
                               check=True, timeout=10)
        finally:
            write_resource_receipt(sys.platform == 'linux')
        if sys.platform == 'linux':
            return run_workload(command, throttle_watch_directories(), throttle, high)
        return subprocess.call(command)
    linux = sys.platform == 'linux'
    if linux:
        validate_systemd()
    return run_gate(command, linux)


if __name__ == '__main__':
    try:
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
        print(f'error: gate resource admission failed: {error}', file=sys.stderr)
        sys.exit(2)
