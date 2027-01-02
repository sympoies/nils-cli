"""Exercise plain Cargo and normal delete on Linux with a private sccache server."""
import argparse
import os
from pathlib import Path
import select
import socket
import struct
import subprocess
import tempfile
import time

from tmux_probe import TmuxProbe


def peer(client):
    credentials = client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
    return struct.unpack('3i', credentials)[0]


def probe(binary, root):
    # The provider runs Cargo in an unrelated, dependency-free workspace.
    (root / 'src').mkdir()
    (root / 'src/lib.rs').write_text('pub fn answer() -> i32 { 42 }\n')
    (root / 'Cargo.toml').write_text('[package]\nname="plain"\nversion="0.1.0"\nedition="2021"\n')
    (root / 'home').mkdir()
    address = str(root / 'server.sock')
    path = os.environ['PATH']
    rustup = os.environ.get('RUSTUP_HOME', str(Path.home() / '.rustup'))
    os.environ.clear()
    os.environ.update(
        HOME=str(root / 'home'), SHELL='/bin/sh', PATH=path, RUSTUP_HOME=rustup,
        XDG_RUNTIME_DIR=f'/run/user/{os.getuid()}', XDG_STATE_HOME=str(root / 'xdg'),
        AGENT_HOME=str(root / 'agent'), SCCACHE_DIR=str(root / 'cache'),
        SCCACHE_SERVER_UDS=address, RUSTC_WRAPPER='sccache', CARGO_BUILD_JOBS='1',
        UNRELATED_TEST_MARKER='fixture',
    )
    tmux = root / 'tmux'
    provider = root / 'provider'
    provider.write_text('''#!/bin/sh
[ -n "$AGENT_SESSION_RUNTIME_ID" ] || exit 0
cat /proc/self/cgroup > pane
cargo build --offline > build.log 2>&1
echo $? > result
read finish
''')
    provider.chmod(0o700)

    def agent(*args):
        result = subprocess.run(
            [binary, '--state-dir', root / 'state', *args, '--tmux-bin', tmux, '--format', 'json'],
            capture_output=True, text=True, timeout=30)
        assert result.returncode == 0, result.stdout or result.stderr

    with TmuxProbe() as server:
        # Keep has-session probes available after the provider exits.
        server.run(['new-session', '-d', '-s', 'anchor', 'sleep 90'])
        tmux.write_text(f'#!/bin/sh\nexec tmux -S {server.socket} -N "$@"\n')
        tmux.chmod(0o700)
        try:
            agent('start', '--agent', 'codex', '--cwd', root, '--id', 'cache-fixture',
                  '--agent-bin', provider)
            deadline = time.monotonic() + 30
            while not (root / 'result').exists():
                assert time.monotonic() < deadline, 'Cargo did not finish'
                time.sleep(0.05)
            assert (root / 'result').read_text().strip() == '0', (root / 'build.log').read_text()
            sessions = ['list-sessions', '-F', '#{session_name}']
            session, = set(server.run(sessions).splitlines()) - {'anchor'}
            server.run(['send-keys', '-t', session + ':', 'Enter'])
            while session in server.run(sessions).splitlines():
                assert time.monotonic() < deadline, 'provider did not exit'
                time.sleep(0.05)
            with socket.socket(socket.AF_UNIX) as client:
                client.connect(address)
                process = Path('/proc') / str(peer(client))
                agent('delete', 'cache-fixture')
                assert (process / 'cgroup').read_bytes() != (root / 'pane').read_bytes()
                names = {v.partition(b'=')[0] for v in (process / 'environ').read_bytes().split(b'\0')}
                assert not any(k.startswith((b'AGENT_SESSION_', b'UNRELATED_TEST_MARKER')) for k in names)
                assert not select.select([client], [], [], 0)[0], 'connected client lost its server'
                with socket.socket(socket.AF_UNIX) as after:
                    after.connect(address)
                    assert peer(after) == peer(client), 'server replaced during delete'
                stats = subprocess.check_output(['sccache', '--show-stats'], text=True, timeout=5)
                assert int(stats.splitlines()[0].split()[-1]) > 0, stats
        finally:
            if Path(address).is_socket():
                subprocess.run(['sccache', '--stop-server'], check=True, capture_output=True, timeout=5)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('agent_session', type=Path)
    with tempfile.TemporaryDirectory(dir='/tmp') as directory:
        probe(parser.parse_args().agent_session.resolve(), Path(directory))
    print('PASS: plain Cargo session closed with the same live cache and connected client')
