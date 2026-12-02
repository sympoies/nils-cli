#!/usr/bin/env python3
"""Exercise the release gate and existing publisher against a fake registry."""
import datetime
import http.server
import json
import os
import pathlib
import subprocess
import tempfile
import threading

root = pathlib.Path(__file__).resolve().parents[3]
now = datetime.datetime.now(datetime.timezone.utc)
state = {}

class Registry(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_GET(self):
        parts = self.path.strip('/').split('/')
        name = parts[3]
        if state.get('failure'):
            self.send_error(503)
            return
        if len(parts) == 4 and name in state.get('dates', {}):
            body = {'crate': {'updated_at': state['dates'][name]}}
        elif len(parts) == 5 and name in state.get('existing', set()):
            body = {'version': {}}
        elif len(parts) == 5 and (state['marker'] / name).exists():
            body = {'version': {}}
        else:
            self.send_error(404)
            return
        data = json.dumps(body).encode()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(data)

server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Registry)
threading.Thread(target=server.serve_forever, daemon=True).start()
with tempfile.TemporaryDirectory() as tmp:
    tmp = pathlib.Path(tmp)
    order = tmp / 'order'
    order.write_text('crate-a\ncrate-b\n')
    log = tmp / 'cargo.log'
    cargo = tmp / 'cargo'
    cargo.write_text('''#!/usr/bin/env python3
import json, os, sys
if sys.argv[1] == 'metadata':
    print(json.dumps({'packages': [{'name': n, 'version': '1.2.3', 'dependencies': []} for n in ['crate-a', 'crate-b']]}))
else:
    with open(os.environ['FAKE_LOG'], 'a') as f: f.write(' '.join(sys.argv[1:]) + '\\n')
    if '--dry-run' not in sys.argv: open(os.path.join(os.environ['FAKE_MARKER'], sys.argv[sys.argv.index('-p')+1]), 'w').close()
''')
    cargo.chmod(0o755)
    git = tmp / 'git'
    git.write_text('#!/bin/sh\nif [ "$1" = status ]; then exit 0; fi\nexec /usr/bin/git "$@"\n')
    git.chmod(0o755)
    env = dict(os.environ, PATH=str(tmp) + os.pathsep + os.environ['PATH'], FAKE_LOG=str(log), FAKE_MARKER=str(tmp),
               PUBLISH_CRATES_API_BASE=f'http://127.0.0.1:{server.server_port}/api/v1',
               RELEASE_CRATES_ORDER_FILE=str(order), GITHUB_STEP_SUMMARY=str(tmp / 'summary'))
    env.pop('CARGO_REGISTRY_TOKEN', None)
    def run(days, existing=(), dry=False, version='1.2.3', failure=False):
        state.clear()
        state.update(dates={} if days is None else {'crate-a': (now - datetime.timedelta(days=days)).isoformat()},
                     existing=set(existing), marker=tmp, failure=failure)
        for name in ('crate-a', 'crate-b'):
            (tmp / name).unlink(missing_ok=True)
        log.write_text('')
        (tmp / 'summary').write_text('')
        result = subprocess.run(['python3', 'scripts/release-crates-publish.py', '--days', '7', '--version', version, '--dry-run' if dry else '--publish'], cwd=root, env=env, text=True, capture_output=True)
        return result, log.read_text(), (tmp / 'summary').read_text()
    # Dry-run invokes the actual publisher without credentials; use it for the ordered cases.
    result, calls, summary = run(8)
    assert result.returncode == 0, result.stderr
    assert calls.index('-p crate-a') < calls.index('-p crate-b') and 'publication' in summary.lower()
    result, calls, summary = run(8, dry=True)
    assert result.returncode == 0 and '--dry-run' in calls, result.stderr
    result, calls, summary = run(3, dry=True)
    assert result.returncode == 0 and not calls and '3 days ago' in summary and 'next eligible after' in summary, (result.stderr, summary)
    result, calls, summary = run(None)
    assert result.returncode == 0 and '-p crate-a' in calls and '-p crate-b' in calls, result.stderr
    result, calls, summary = run(3, existing=('crate-a',))
    assert result.returncode == 0 and '-p crate-a' not in calls and '-p crate-b' in calls, (result.stderr, calls)
    result, calls, summary = run(7, dry=True)
    assert result.returncode == 0 and '-p crate-a' in calls, result.stderr
    result, calls, summary = run(8, version='1.2.4')
    assert result.returncode != 0 and not calls and 'failed' in summary, (result.stderr, calls, summary)
    result, calls, summary = run(8, failure=True)
    assert result.returncode != 0 and not calls and 'failed' in summary, (result.stderr, calls, summary)
    server.shutdown()
print('PASS: release-crates-publish.test.sh')
