"""Linux-only supervisor for the offline guest. No ambient provider configuration."""

import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
GATE = HERE.parent.parent.parent.parent / "scripts/ci/gate-resources.py"
BIN = Path("/usr/local/bin")
TOOLS = ("agent-session", "agent-hook", "claude")
PYTHON = "/usr/bin/python3"


def environment(home):
    uid = os.getuid()
    return dict(HOME=str(home), TMPDIR=str(home), PATH="/usr/local/bin:/usr/bin:/bin",
                LANG="C.UTF-8", TERM="xterm-256color", SHELL="/bin/sh",
                XDG_RUNTIME_DIR=f"/run/user/{uid}",
                DBUS_SESSION_BUS_ADDRESS=f"unix:path=/run/user/{uid}/bus",
                NILS_CLI_GATE_MEMORY_MAX_GIB="6", NILS_CLI_GATE_MIN_AVAILABLE_GIB="8",
                NILS_CLI_GATE_TIMEOUT_SECONDS="30", CARGO_BUILD_JOBS="4")


def canonical(mountinfo):
    found = False
    for line in mountinfo.splitlines():
        head, _, tail = line.partition(" - ")
        fields = head.split()
        if len(fields) < 5 or not tail or fields[4].startswith("/sys/fs/cgroup/"):
            return False
        if tail.split()[0] == "cgroup2":
            if found or fields[3:5] != ["/", "/sys/fs/cgroup"]:
                return False
            found = True
    return found


def offline():
    if [name for _, name in socket.if_nameindex()] != ["lo"]:
        return False
    return all(not subprocess.check_output(
        ["/usr/sbin/ip", family, "route", "show", "default"], timeout=3,
        env={"PATH": "/usr/bin:/bin"},
    ) for family in ("-4", "-6"))


def bubblewrap(root, consumer):
    uid, gid = os.getuid(), os.getgid()
    runtime = Path(f"/run/user/{uid}")
    args = ["/usr/bin/bwrap", "--die-with-parent", "--unshare-user",
            "--uid", str(uid), "--gid", str(gid), "--share-net", "--unshare-ipc",
            "--unshare-uts", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp",
            "--dir", "/run/systemd/system", "--bind", str(root), "/f", "--chdir", "/f/home"]
    for path in ("/usr", "/etc/ssl", "/etc/os-release", "/etc/passwd", "/etc/group",
                 "/etc/ld.so.cache"):
        args.extend(["--ro-bind", path, path])
    for name in ("bin", "lib", "lib64"):
        args.extend(["--symlink", "usr/" + name, "/" + name])
    for name in ("hosts", "nsswitch.conf"):
        args.extend(["--ro-bind", str(root / name), "/etc/" + name])
    # A second bind below the cgroup root invalidates vanished-scope evidence.
    for path in (Path("/sys/fs/cgroup"), runtime / "bus", runtime / "systemd/private"):
        args.extend(["--bind", str(path), str(path)])
    for name in TOOLS:
        args.extend(["--ro-bind", str(BIN / name), "/fixture/bin/" + name])
    for name in ("claude_auth_runtime.py", "claude_auth_sandbox.py", "claude_auth_inference.py",
                 "native_notice_inference.py", "native_notice_runtime.py", "auth-publication/broker.py"):
        args.extend(["--ro-bind", str(HERE / name), "/fixture/" + name])
    if consumer:
        args.extend(["--ro-bind", str(consumer), "/fixture/consumer"])
    return args + ["--setenv", "HOME", "/f/home", "--setenv", "TMPDIR", "/f/home",
                   "--setenv", "PATH", "/fixture/bin:/usr/bin:/bin",
                   PYTHON, "-IB", "/fixture/claude_auth_runtime.py"]


def bind_listener():
    # This process runs as namespace root only long enough to open port 443.
    # Its network is private, including for the nested, unprivileged sandbox.
    if (not sys.argv[1:] or sys.argv[1] != "/usr/bin/bwrap" or not offline()
            or os.readlink("/proc/self/ns/net") == os.environ["GUEST_NETWORK"]):
        return 2
    subprocess.run(["/usr/sbin/ip", "link", "set", "lo", "up"], check=True, timeout=3)
    if not offline():
        return 2
    receipt = json.loads(Path(os.environ["NILS_CLI_GATE_RECEIPT"]).read_text())
    if (receipt["mismatch"] or receipt["effective"]["memory_max"]["bytes"] != 6 * 1024**3
            or receipt["effective"]["memory_swap_max"]["bytes"] != 0):
        return 2
    listener = socket.socket()
    listener.bind(("127.0.0.1", 443))
    listener.listen()
    os.dup2(listener.fileno(), 3)
    os.set_inheritable(3, True)
    os.execv("/usr/bin/bwrap", sys.argv[1:])


def run(root, consumer):
    (root / "home").mkdir(mode=0o700)
    (root / "hosts").write_text("127.0.0.1 localhost api.anthropic.com\n")
    (root / "nsswitch.conf").write_text("hosts: files\npasswd: files\ngroup: files\n")
    command = [PYTHON, "-IB", str(GATE), "--", "/usr/bin/timeout", "-k", "5", "550",
               "/usr/bin/unshare", "-Urn", PYTHON, "-IB", str(Path(__file__).resolve()),
               *bubblewrap(root, consumer)]
    # The repository gate owns the whole slice, including the separate tmux
    # scopes. It stops the slice before returning, even after a worker timeout.
    env = environment(root)
    env["GUEST_NETWORK"] = os.readlink("/proc/self/ns/net")
    gate = subprocess.Popen(command, env=env, cwd=root, start_new_session=True,
                            stderr=subprocess.DEVNULL)
    try:
        return gate.wait(timeout=560)
    finally:
        if gate.poll() is None:
            gate.terminate()
            gate.wait(timeout=35)


def clean(root):
    name = root / "net"
    if name.exists():
        for entry in Path("/proc").iterdir():
            if entry.name.isdecimal():
                try:
                    if os.readlink(entry / "ns/net") == name.read_text():
                        return False
                except (FileNotFoundError, PermissionError):
                    continue
    sock = root / "home/tmux/private.sock"
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(1)
        try:
            s.connect(str(sock))
        except (ConnectionRefusedError, FileNotFoundError):
            return True
    return False


def setup(consumer=None):
    if sys.platform != "linux" or not os.getuid():
        print("UNRUN guest-prerequisites")
        return 2
    if not offline():
        print("UNRUN guest-network")
        return 2
    if (not canonical(Path("/proc/self/mountinfo").read_text())
            or not GATE.is_file() or not all((BIN / t).is_file() for t in TOOLS)):
        print("UNRUN guest-prerequisites")
        return 2
    if consumer and (not consumer.is_file() or not os.access(consumer, os.X_OK)):
        print("UNRUN consumer-unavailable")
        return 2
    import fcntl

    # Each run has a new HOME and gate state. Serialize fixtures for this
    # disposable user without leaving a lock file in the runtime directory.
    runtime = os.open(f"/run/user/{os.getuid()}", os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(runtime, fcntl.LOCK_EX | fcntl.LOCK_NB)
        signal.signal(signal.SIGTERM, signal.default_int_handler)
        return supervise(consumer)
    except BlockingIOError:
        print("UNRUN guest-in-use")
        return 2
    finally:
        os.close(runtime)


def supervise(consumer):
    directory = tempfile.TemporaryDirectory(prefix="claude-test-", dir="/tmp")
    try:
        with directory as path:
            root = Path(path)
            try:
                status = run(root, consumer)
            except (KeyboardInterrupt, subprocess.TimeoutExpired):
                status = 1
            except OSError:
                status = 2
            verified = clean(root)
        verified = verified and not root.exists()
    except OSError:
        verified = False
    if not verified:
        print("FAIL cleanup")
        return 1
    print("PASS verify-clean")
    if status == 2:
        print("UNRUN prerequisites")
    elif status:
        print("FAIL incomplete")
    return status


if __name__ == "__main__":
    sys.exit(bind_listener())
