#!/usr/bin/env python3
"""Parity guard between the scoped and full CI check paths (#5763).

Every audit that scripts/ci/nils-cli-scoped-checks.sh executes must also
execute on the full path (scripts/ci/nils-cli-verification.sh). A
FULL-scoped merge once skipped tempdir-leak-audit while the scoped path ran
it, so a failure the required scoped `test` check enforces reached main.
The comparison is over what the two scripts execute, not workflow step
names; an intentional difference belongs in SCOPED_ONLY_WITH_REASON with
its reason.

The full-path side comes from a real full-mode run of the verification
script in a stub fixture repository, not from a flat text parse: a text
parse counts run lines in every branch, so a docs-only call would hide a
missing full-mode call. The scoped script has no mode branches, so its
side stays a text parse of its run lines.

The regression case removes only the full-mode docs-prose-audit.sh call and
keeps the docs-only one, and the parity check must flag it. The last test
proves the full path fails when the tempdir-leak audit finds a violation,
using a stub fixture repository instead of a real violation. No test in
this file launches a compiler.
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
DOCS_PROSE_AUDIT = 'scripts/ci/docs-prose-audit.sh'
ZSH_COMPLETION_TEST = 'tests/zsh/completion.test.zsh'
# run_test wraps cargo nextest commands in this report wrapper without
# naming it on a run line, so the fixture stub set adds it explicitly.
GATE_REPORTS_WRAPPER = 'scripts/ci/gate-reports.py'
DOCS_ONLY_BRANCH_OPEN = 'if [[ "$docs_only" -eq 1 ]]; then'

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
# A repository script named in one recorded stub call. The extension filter
# matches AUDIT_PATH so both sides of the comparison speak the same dialect.
CALL_PATH = re.compile(
    r"""(?:^|[\s"'])((?:scripts/ci|tests)/[A-Za-z0-9_./-]+\.(?:sh|py|zsh))""")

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


def build_stub_fixture(root, full_script, stubbed):
    """A fixture repository whose full path runs every named script as a stub.

    scripts/ci is copied in whole; the verification script under test is
    installed over the copy; each script in ``stubbed`` becomes a logging
    stub writing to $FIXTURE_CALLS. The cargo/zsh/node/npx binaries become
    logging stubs and systemd-run a pass-through, so the run stays hermetic.
    """
    fixture = root / 'repo'
    shutil.copytree(ROOT / 'scripts/ci', fixture / 'scripts/ci')
    (fixture / 'scripts/ci/nils-cli-verification.sh').write_text(
        full_script.read_text())
    subprocess.run(['git', 'init', '-q'], cwd=fixture, check=True)
    for relative in sorted(stubbed):
        stub = fixture / relative
        stub.parent.mkdir(parents=True, exist_ok=True)
        stub.write_text(PYTHON_STUB if relative.endswith('.py') else SHELL_STUB)
        stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
    binaries = root / 'bin'
    binaries.mkdir()
    for name in ('cargo', 'cargo-nextest', 'zsh', 'node', 'npx'):
        stub = binaries / name
        stub.write_text(SHELL_STUB)
        stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
    # Keep node_scoped hermetic: drop the systemd-run scope wrapper and
    # exec the command it was given.
    systemd_run = binaries / 'systemd-run'
    systemd_run.write_text(PASS_THROUGH_STUB)
    systemd_run.chmod(systemd_run.stat().st_mode | stat.S_IXUSR)
    return fixture, binaries


def fixture_env(binaries, calls):
    return dict(os.environ,
                PATH=f'{binaries}{os.pathsep}{os.environ["PATH"]}',
                FIXTURE_CALLS=str(calls),
                NILS_CLI_GATE_ACTIVE='1',
                NILS_CLI_TEST_RUNNER='nextest')


def full_mode_stub_set(full_script):
    """Every script a full-mode fixture run may execute, as logging stubs.

    The text parse is a superset of any mode's run lines, which makes it a
    safe stub set. The tempdir-leak audit is stubbed here so the run records
    it like every other check; the leak test keeps it real for its own
    purpose. The zsh completion test runs through the stubbed zsh binary, so
    stubbing the file itself would be pointless and its path is recorded by
    the binary stub instead.
    """
    return ((executed_scripts(full_script) | {GATE_REPORTS_WRAPPER})
            - {ZSH_COMPLETION_TEST})


def full_mode_executed(full_script):
    """The repository scripts the full path executes in full mode.

    Runs the given verification script in full mode (no --docs-only) in the
    stub fixture: every check it executes is a logging stub, the run
    completes without a compiler, and the recorded calls are the full-mode
    execution set. A flat text parse cannot answer this question: it counts
    run lines in every branch, so a docs-only call would pass as full-mode
    evidence (the F1 regression).
    """
    with tempfile.TemporaryDirectory(prefix='scoped-full-parity-') as directory:
        root = Path(directory)
        fixture, binaries = build_stub_fixture(
            root, full_script, full_mode_stub_set(full_script))
        calls = root / 'calls.log'
        result = subprocess.run(
            ['bash', 'scripts/ci/nils-cli-verification.sh'],
            cwd=fixture, env=fixture_env(binaries, calls), text=True,
            capture_output=True, timeout=300)
        if result.returncode != 0:
            raise AssertionError(
                f'the full-mode fixture run exited {result.returncode}; the '
                'derivation needs a completed run:\n' + result.stderr[-2000:])
        if not calls.exists():
            raise AssertionError('the full-mode fixture run recorded no stub calls')
        executed = set()
        for line in calls.read_text().splitlines():
            match = CALL_PATH.search(line)
            if match is not None:
                executed.add(match.group(1))
        return executed


def remove_full_mode_docs_prose_call(text):
    """Drop the full-mode docs-prose-audit.sh call, keep the docs-only one.

    The docs-only branch exits before the rest of the script, so its calls
    are not full-mode evidence. Exactly one full-mode call must exist; the
    regression fixture removes it to reproduce the F1 omission.
    """
    marker = f'run bash {DOCS_PROSE_AUDIT}'
    out = []
    in_docs_only = False
    removed = 0
    for line in text.splitlines(keepends=True):
        stripped = line.strip()
        if stripped == DOCS_ONLY_BRANCH_OPEN:
            in_docs_only = True
        elif in_docs_only and stripped == 'fi':
            in_docs_only = False
        elif not in_docs_only and stripped.startswith(marker):
            removed += 1
            continue
        out.append(line)
    if removed != 1:
        raise AssertionError(
            f'expected exactly one full-mode {DOCS_PROSE_AUDIT} call in '
            f'scripts/ci/nils-cli-verification.sh, removed {removed}')
    return ''.join(out)


class AuditParityTests(unittest.TestCase):
    def test_every_scoped_audit_also_runs_on_the_full_path(self):
        scoped = executed_scripts(SCOPED_SCRIPT)
        full = full_mode_executed(FULL_SCRIPT)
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


class FullModeOmissionRegressionTests(unittest.TestCase):
    """A docs-only call must not count as full-mode evidence (F1).

    Removing only the full-mode docs-prose-audit.sh call from
    scripts/ci/nils-cli-verification.sh and keeping the docs-only one must
    leave the parity check failing: the full path no longer runs the audit
    in full mode, which is what the scoped lane's required checks enforce.
    """

    def test_parity_flags_a_full_mode_docs_prose_omission(self):
        doctored = remove_full_mode_docs_prose_call(FULL_SCRIPT.read_text())
        with tempfile.TemporaryDirectory(prefix='scoped-full-parity-') as directory:
            doctored_path = Path(directory) / 'nils-cli-verification.sh'
            doctored_path.write_text(doctored)
            full = full_mode_executed(doctored_path)
        scoped = executed_scripts(SCOPED_SCRIPT)
        self.assertIn(DOCS_PROSE_AUDIT, scoped,
                      'the parity fixture lost its subject')
        missing = scoped - full - set(SCOPED_ONLY_WITH_REASON)
        self.assertIn(
            DOCS_PROSE_AUDIT, missing,
            'the parity check counted a docs-only call as full-mode '
            'evidence; the full side must come from a real full-mode run')


class FullPathFailsOnTempdirLeakTests(unittest.TestCase):
    """The full path fails when the tempdir-leak audit finds a violation.

    Runs the real scripts/ci/nils-cli-verification.sh in a fixture
    repository: every other check it executes is a logging stub, the
    tempdir-leak audit stays real, and crates/ holds one synthetic
    violation. The run must stop at the audit with a nonzero exit.
    """

    def test_full_path_fails_when_the_audit_finds_a_violation(self):
        with tempfile.TemporaryDirectory(prefix='scoped-full-parity-') as directory:
            root = Path(directory)
            stubbed = executed_scripts(FULL_SCRIPT) - {TEMPDIR_AUDIT, ZSH_COMPLETION_TEST}
            fixture, binaries = build_stub_fixture(root, FULL_SCRIPT, stubbed)
            # One synthetic violation of audit pattern 1: a static TempDir is
            # never dropped, so its directory is never removed.
            leak = fixture / 'crates/leaky/src/lib.rs'
            leak.parent.mkdir(parents=True)
            leak.write_text(
                'static SHARED: std::sync::OnceLock<tempfile::TempDir> =\n'
                '    std::sync::OnceLock::new();\n')
            calls = root / 'calls.log'
            result = subprocess.run(['bash', 'scripts/ci/nils-cli-verification.sh'],
                                    cwd=fixture, env=fixture_env(binaries, calls),
                                    text=True, capture_output=True, timeout=300)
            self.assertNotEqual(result.returncode, 0,
                                'the full path passed a synthetic tempdir leak')
            self.assertIn(TEMPDIR_AUDIT, result.stderr,
                            'the failure did not come from the tempdir-leak audit')
            self.assertIn('crates/leaky/src/lib.rs', result.stderr,
                            'the audit did not name the violating site')
            self.assertTrue(calls.exists(), 'no stubbed check ran before the audit')


if __name__ == '__main__':
    unittest.main()