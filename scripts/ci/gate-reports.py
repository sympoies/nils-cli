#!/usr/bin/env python3
"""Keep nextest reports and recorded history independent of Cargo caches."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import uuid


def run_with_progress(command, environment, progress):
    # Publish only counter changes, never arbitrary test output. A long test
    # can follow any result, so even the last result in a burst matters.
    environment['NEXTEST_SHOW_PROGRESS'] = 'counter'
    environment['NEXTEST_STATUS_LEVEL'] = 'pass'
    previous = None
    with subprocess.Popen(command, env=environment, stderr=subprocess.PIPE) as runner:
        for line in runner.stderr:
            sys.stderr.buffer.write(line)
            sys.stderr.buffer.flush()
            if not progress:
                continue
            # A forced color setting survives redirection to a pipe.
            line = re.sub(rb'\x1b\[[0-9;]*m', b'', line)
            start = re.match(rb'\s*Starting (\d+) tests? across ', line)
            result = re.match(rb'\s*[A-Z0-9 ]+\[\s*[\d.]+s\]\s+\(\s*(\d+)/(\d+)\)', line)
            if start:
                done, total = 0, int(start[1])
            elif result:
                done, total = int(result[1]), int(result[2])
            else:
                continue
            if previous == (done, total):
                continue
            try:
                temporary = Path(progress + '.tmp')
                temporary.write_text(f'nextest {done} {total} {runner.pid}\n')
                temporary.replace(progress)
                previous = done, total
            except OSError:
                progress = None
        return runner.wait()


def run(arguments):
    repo = Path(__file__).resolve().parents[2]
    configured = os.environ.get('NILS_CLI_REPORT_DIR')
    if configured:
        output = Path(configured).expanduser().resolve()
    else:
        state = Path(os.environ.get('XDG_STATE_HOME', Path.home() / '.local/state'))
        owner = hashlib.sha256(str(repo).encode()).hexdigest()[:16]
        output = (state / 'nils-cli/reports' / owner / uuid.uuid4().hex).resolve()
    targets = [repo / 'target']
    if os.environ.get('CARGO_TARGET_DIR'):
        targets.append(Path(os.environ['CARGO_TARGET_DIR']).resolve())
    if any(output == target.resolve() or target.resolve() in output.parents for target in targets):
        raise ValueError('NILS_CLI_REPORT_DIR must be outside Cargo target directories')
    output.mkdir(parents=True, exist_ok=True)
    config = output / 'nextest-reports.toml'
    config.write_text('[store]\ndir = ' + json.dumps(str(output / 'nextest'), ensure_ascii=False) + '\n',
                      encoding='utf-8')
    environment = dict(os.environ, NEXTEST_STATE_DIR=str(output / 'history'))
    print(f'gate reports: {output}', flush=True)
    # Tool defaults preserve all repository profiles, filters, and timeouts.
    separator = arguments.index('--') if '--' in arguments else len(arguments)
    command = [*arguments[:separator], '--tool-config-file', f'nils-gate:{config}',
               *arguments[separator:]]
    progress = environment.pop('NILS_CLI_GATE_PROGRESS', None)
    if progress and '--no-run' not in arguments:
        return run_with_progress(command, environment, progress)
    return subprocess.call(command, env=environment)


if __name__ == '__main__':
    try:
        sys.exit(run(sys.argv[1:]))
    except (OSError, ValueError) as error:
        print(f'error: gate report routing failed: {error}', file=sys.stderr)
        sys.exit(2)
