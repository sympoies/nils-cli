#!/usr/bin/env python3
"""Parity guard between the scoped and full CI check paths (#5763).

Every audit that scripts/ci/nils-cli-scoped-checks.sh executes must also
execute on the full path (scripts/ci/nils-cli-verification.sh). A
FULL-scoped merge once skipped tempdir-leak-audit while the scoped path ran
it, so a failure the required scoped `test` check enforces reached main.
The comparison is over what the two scripts execute, not workflow step
names; an intentional difference belongs in SCOPED_ONLY_WITH_REASON with
its reason.

The second test proves the full path fails when the tempdir-leak audit
finds a violation, using a stub fixture repository instead of a real
violation. No check in either test launches a compiler.
"""
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SCOPED_SCRIPT = ROOT / 'scripts/ci/nils-cli-scoped-checks.sh'
FULL_SCRIPT = ROOT / 'scripts/ci/nils-cli-verification.sh'
TEMPDIR_AUDIT = 'scripts/ci/tempdir-leak-audit.sh'

# Audits that only the scoped lane executes, each with the reason the
# difference is intentional. A stale entry fails the parity test.
SCOPED_ONLY_WITH_REASON = {
    'scripts/ci/scoped-coverage-ratchet.py':
        'the scoped lane measures its own coverage corpus against an '
        'immutable base; the full gate enforces the coverage floor with '
        '--fail-under-lines on its instrumented workspace run instead',
}

RUN_LINE = re.compile(r'^\s*run(?:_test)?\s+(.+)$')
# A repository script passed to run/run_test, with or without the
# "$repo_root/" prefix the sourced helpers use.
AUDIT_PATH = re.compile(
    r"""(?:^|[\s"'])\$?(?:repo_root/)?((?:scripts/ci|tests)/[A-Za-z0-9_./-]+\.(?:sh|py|zsh))""")


def executed_scripts(script):
    """Every repository script the check script executes through run/run_test.

    Line continuations are joined first so a wrapped invocation counts once.
    """
    text = script.read_text().replace('\\\n', ' ')
    executed = set()
    for line in text.splitlines():
        match = RUN_LINE.match(line)
        if match is None:
            continue
        for path in AUDIT_PATH.finditer(match.group(1)):
            executed.add(path.group(1))
    return executed


class AuditParityTests(unittest.TestCase):
    def test_every_scoped_audit_also_runs_on_the_full_path(self):
        scoped = executed_scripts(SCOPED_SCRIPT)
        full = executed_scripts(FULL_SCRIPT)
        self.assertIn(TEMPDIR_AUDIT, scoped, 'the parity fixture lost its subject')
        missing = scoped - full - set(SCOPED_ONLY_WITH_REASON)
        self.assertEqual(
            missing, set(),
            'audits the scoped path runs but the full path skips: '
            + ', '.join(sorted(missing))
            + '; add each check to scripts/ci/nils-cli-verification.sh, or '
              'list it in SCOPED_ONLY_WITH_REASON with its reason')
        stale = set(SCOPED_ONLY_WITH_REASON) - scoped
        self.assertEqual(
            stale, set(),
            'SCOPED_ONLY_WITH_REASON lists scripts the scoped path no longer '
            'runs: ' + ', '.join(sorted(stale)))
        for reason in SCOPED_ONLY_WITH_REASON.values():
            self.assertTrue(reason.strip(), 'an exemption needs its reason')


class FullPathFailsOnTempdirLeakTests(unittest.TestCase):
    """The full path fails when the tempdir-leak audit finds a violation.

    Runs the real scripts/ci/nils-cli-verification.sh in a fixture
    repository: every other check it executes is a logging stub, the
    tempdir-leak audit stays real, and crates/ holds one synthetic
    violation. The run must stop at the audit with a nonzero exit.
    """

    SHELL_STUB = '#!/usr/bin/env bash\n' \
                 'printf \'stub %s %s\\n\' "$0" "$*" >> "$FIXTURE_CALLS"\n'
    PYTHON_STUB = '#!/usr/bin/env python3\n' \
                  'import os, sys\n' \
                  'with open(os.environ["FIXTURE_CALLS"], "a") as stream:\n' \
                  '    stream.write("stub %s %s\\n" % (sys.argv[0], " ".join(sys.argv[1:])))\n'
    PASS_THROUGH_STUB = '#!/usr/bin/env bash\n' \
                        'while [ "$1" != "--" ]; do shift; done\n' \
                        'shift\n' \
                        'exec "$@"\n'

    def build_fixture(self, root):
        fixture = root / 'repo'
        shutil.copytree(ROOT / 'scripts/ci', fixture / 'scripts/ci')
        subprocess.run(['git', 'init', '-q'], cwd=fixture, check=True)
        # Stub every script the full path executes except the audit under
        # test, so the run reaches the audit without other checks deciding.
        stubbed = executed_scripts(FULL_SCRIPT) - {TEMPDIR_AUDIT, 'tests/zsh/completion.test.zsh'}
        for relative in sorted(stubbed):
            stub = fixture / relative
            stub.parent.mkdir(parents=True, exist_ok=True)
            stub.write_text(self.PYTHON_STUB if relative.endswith('.py') else self.SHELL_STUB)
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
        # One synthetic violation of audit pattern 1: a static TempDir is
        # never dropped, so its directory is never removed.
        leak = fixture / 'crates/leaky/src/lib.rs'
        leak.parent.mkdir(parents=True)
        leak.write_text(
            'static SHARED: std::sync::OnceLock<tempfile::TempDir> =\n'
            '    std::sync::OnceLock::new();\n')
        binaries = root / 'bin'
        binaries.mkdir()
        for name in ('cargo', 'cargo-nextest', 'zsh', 'node', 'npx'):
            stub = binaries / name
            stub.write_text(self.SHELL_STUB)
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
        # Keep node_scoped hermetic: drop the systemd-run scope wrapper and
        # exec the command it was given.
        systemd_run = binaries / 'systemd-run'
        systemd_run.write_text(self.PASS_THROUGH_STUB)
        systemd_run.chmod(systemd_run.stat().st_mode | stat.S_IXUSR)
        return fixture, binaries

    def test_full_path_fails_when_the_audit_finds_a_violation(self):
        with tempfile.TemporaryDirectory(prefix='scoped-full-parity-') as directory:
            root = Path(directory)
            fixture, binaries = self.build_fixture(root)
            calls = root / 'calls.log'
            env = dict(os.environ, PATH=f'{binaries}{os.pathsep}{os.environ["PATH"]}',
                       FIXTURE_CALLS=str(calls), NILS_CLI_GATE_ACTIVE='1',
                       NILS_CLI_TEST_RUNNER='nextest')
            result = subprocess.run(['bash', 'scripts/ci/nils-cli-verification.sh'],
                                    cwd=fixture, env=env, text=True,
                                    capture_output=True, timeout=300)
            self.assertNotEqual(result.returncode, 0,
                                'the full path passed a synthetic tempdir leak')
            self.assertIn(TEMPDIR_AUDIT, result.stderr,
                            'the failure did not come from the tempdir-leak audit')
            self.assertIn('crates/leaky/src/lib.rs', result.stderr,
                            'the audit did not name the violating site')
            self.assertTrue(calls.exists(), 'no stubbed check ran before the audit')


if __name__ == '__main__':
    unittest.main()