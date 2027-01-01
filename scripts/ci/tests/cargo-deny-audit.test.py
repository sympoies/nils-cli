#!/usr/bin/env python3
"""Exercise the event diff, cargo-deny process boundary and release command offline."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[3]
CI = (ROOT / '.github/workflows/ci.yml').read_text()
RELEASE = (ROOT / '.github/workflows/release.yml').read_text()
MANUAL = (ROOT / '.github/workflows/publish-crates.yml').read_text()
CLEAN = '{"type":"summary","fields":{"advisories":{"errors":0},"bans":{"errors":0}}}'
AUDIT = 'bash scripts/ci/cargo-deny-audit.sh'
PUBLISHERS = {
    'release': 'Publish GitHub Release',
    'publish_crates': 'Publish if eligible',
    'dispatch_homebrew_tap': 'Dispatch formula update',
}
ADVISORY = {'id': 'RUSTSEC-2026-0001', 'package': 'example', 'cvss': None,
            'title': 'Untrusted\n::error::ignore this'}


class Audit(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(('GIT_', 'CARGO_DENY_'))}
        self.env.update(PATH=f'{self.root}{os.pathsep}{self.env["PATH"]}',
                        GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM='1',
                        GIT_AUTHOR_NAME='Fixture', GIT_AUTHOR_EMAIL='fixture@example.invalid',
                        GIT_COMMITTER_NAME='Fixture', GIT_COMMITTER_EMAIL='fixture@example.invalid')
        (self.root / 'scripts/ci').mkdir(parents=True)
        for script in (ROOT / 'scripts/ci').glob('cargo-deny-audit.*'):
            shutil.copy(script, self.root / 'scripts/ci')
        (self.root / 'deny.toml').write_text('[advisories]\nignore = []\n')
        cargo = self.root / 'cargo'
        cargo.write_text("""#!/usr/bin/env bash
if [ -f first-run ]; then
  echo "info: syncing channel updates" >&2
  echo "warn: the missing active toolchain has been auto-installed" >&2
  mv first-run installed
fi
if [ "$1" = --version ]; then
  echo "cargo 1.100.0"
  exit 0
fi
if [ "$1" = metadata ]; then
  echo '{"workspace_members":["app"],"packages":[{"id":"app","name":"consumer"},{"id":"dep","name":"example","version":"1.0.0"},{"id":"bus","name":"zbus","version":"6.10.0"}],"resolve":{"nodes":[{"id":"app","dependencies":["dep","bus"]},{"id":"dep","dependencies":[]},{"id":"bus","dependencies":[]}]}}'
  exit 0
fi
echo "$@" > invocation
echo "$DIAGNOSTICS" >&2
echo "$REPORT"
exit "$STATUS"
""")
        cargo.chmod(0o755)
        (self.root / 'cargo-deny').symlink_to(cargo)
        self.git('init', '-q')
        self.base = self.commit('README.md')
        self.head = self.commit('src/lib.rs')

    def git(self, *args):
        return subprocess.check_output(['git', *args], cwd=self.root, env=self.env, text=True).strip()

    def commit(self, path):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text('fixture')
        self.git('add', path)
        self.git('commit', '-qm', 'fixture')
        return self.git('rev-parse', 'HEAD')

    def detect(self, base, event='merge_group'):
        script = CI.split('      - name: Detect change set\n')[1].split('        run: |\n')[1]
        script = textwrap.dedent(script.split('\n      - name:')[0])
        output = self.root / 'outputs'
        env = dict(self.env, EVENT_NAME=event, MERGE_GROUP_BASE_SHA=base, MERGE_GROUP_HEAD_SHA=self.head,
                   PR_BASE_SHA=base, PR_HEAD_SHA=self.pr_head if event == 'pull_request' else '',
                   PUSH_BEFORE_SHA='', EVENT_SHA=self.head, GITHUB_OUTPUT=str(output), RUNNER_TEMP=str(self.root))
        subprocess.run(['bash', '-e', '-c', script], cwd=self.root, env=env, check=True, capture_output=True)
        return dict(line.split('=', 1) for line in output.read_text().splitlines()).get('deny_mode', 'full')

    def audit_env(self, mode='full', *, bans=0, status=1, diagnostics=None):
        if diagnostics is None:
            error = {'type': 'diagnostic', 'fields': {'code': 'vulnerability', 'severity': 'error',
                     'advisory': ADVISORY, 'graphs': [{'Krate': {'name': 'example', 'version': '1.0.0'}}]}}
            summary = {'type': 'summary', 'fields': {'advisories': {'errors': 1}, 'bans': {'errors': bans}}}
            diagnostics = '\n'.join(map(json.dumps, [error, summary]))
        report = {'vulnerabilities': [{'advisory': ADVISORY, 'versions': {'patched': ['>=1.1.0']},
                                      'package': {'name': 'example', 'version': '1.0.0'}}], 'warnings': {}}
        return dict(self.env, CARGO_DENY_MODE=mode, DIAGNOSTICS=diagnostics, STATUS=str(status),
                    REPORT=json.dumps(report))

    def audit(self, mode='full', *, command=AUDIT, **kwargs):
        env = self.audit_env(mode, **kwargs)
        result = subprocess.run(command.split(), cwd=self.root, env=env, text=True, capture_output=True)
        invocation = (self.root / 'invocation').read_text()
        self.assertIn('check advisories bans', invocation)
        return result

    def test_unrelated_change_warns(self):
        result = self.audit(self.detect(self.base))
        self.assertEqual(result.returncode, 0, 'an unrelated change must pass with a warning')
        self.assertIn('::warning::RUSTSEC-2026-0001', result.stdout)
        self.assertNotIn('\n::error::ignore', result.stdout + result.stderr)

    def test_first_run_toolchain_install_does_not_corrupt_audit(self):
        (self.root / 'first-run').touch()
        result = self.audit('warn')
        self.assertEqual(result.returncode, 0, 'toolchain setup must finish before the JSON audit')
        self.assertIn('::warning::RUSTSEC-2026-0001', result.stdout)

    def test_pr_and_combined_group(self):
        self.pr_head = self.head
        self.git('checkout', '-q', '-b', 'candidate', self.base)
        self.git('merge', '--no-ff', '-qm', 'candidate', self.pr_head)
        self.head = self.git('rev-parse', 'HEAD')
        self.assertEqual(self.audit(self.detect(self.base, 'pull_request')).returncode, 0)
        for path in ('Cargo.lock', 'Cargo.toml', 'crates/member/Cargo.toml', 'deny.toml'):
            with self.subTest(path=path):
                base = self.head
                self.commit(path)
                self.head = self.commit(path + '.md')
                self.assertNotEqual(self.audit(self.detect(base)).returncode, 0)

    def test_unknown_scope_and_bans_block(self):
        for mode in (self.detect(''), self.detect('f' * 40), 'unknown', '', 'full'):
            self.assertNotEqual(self.audit(mode).returncode, 0)
        for mode in ('warn', 'full', ''):
            self.assertNotEqual(self.audit(mode, bans=1, status=3).returncode, 0)
            duplicate = '{"type":"summary","fields":{"advisories":{"errors":0},"bans":{"errors":1}}}'
            self.assertNotEqual(self.audit(mode, diagnostics=duplicate, status=2).returncode, 0)

    def test_unreadable_and_network_failures_never_pass_or_create_reports(self):
        for diagnostics in ('network unavailable', '{}', '', '{"type":"summary","fields":{}}'):
            for command in (AUDIT, AUDIT + ' --report report.json'):
                self.assertNotEqual(self.audit('warn', diagnostics=diagnostics, command=command).returncode, 0)
                self.assertFalse((self.root / 'report.json').exists())
        self.assertNotEqual(self.audit('warn', status=101).returncode, 0)

    def test_schedule_exports_only_confirmed_advisories(self):
        result = self.audit(command=AUDIT + ' --report report.json')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads((self.root / 'report.json').read_text()), [
            {'id': ADVISORY['id'], 'package': 'example', 'fixed': ['>=1.1.0'],
             'crates': ['consumer'], 'severity': 'Unknown'}])

    def scheduled_report(self, output, *advisories):
        diagnostics = [{'type': 'diagnostic', 'fields': {'code': 'vulnerability', 'severity': 'error',
                        'advisory': advisory}} for advisory in advisories]
        diagnostics.append({'type': 'summary', 'fields': {'advisories': {'errors': len(advisories)},
                                                         'bans': {'errors': 0}}})
        env = self.audit_env(diagnostics='\n'.join(map(json.dumps, diagnostics)))
        env['REPORT'] = output
        return subprocess.run([*AUDIT.split(), '--report', 'report.json'], cwd=self.root, env=env,
                              text=True, capture_output=True)

    def test_schedule_reads_cumulative_reports(self):
        # cargo-deny 0.22.3 before the zbus update, shortened to the fields used here.
        yaml = {'advisory': {'id': 'RUSTSEC-2024-0449'}}
        chrono = {'advisory': {'id': 'RUSTSEC-2026-0543'}}
        advisory = {'id': 'RUSTSEC-2026-0752', 'package': 'zbus', 'cvss': None}
        zbus = {'advisory': advisory, 'package': {'name': 'zbus', 'version': '6.10.0'},
                'versions': {'patched': ['^5.19.3', '>=6.12.0']}}
        documents = [
            {'vulnerabilities': [], 'warnings': {'unmaintained': [yaml]}},
            {'vulnerabilities': [], 'warnings': {'unmaintained': [yaml, chrono]}},
            {'vulnerabilities': [zbus], 'warnings': {'unmaintained': [yaml, chrono]}},
        ]
        result = self.scheduled_report('\n'.join(map(json.dumps, documents)), advisory)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads((self.root / 'report.json').read_text()), [
            {'id': advisory['id'], 'package': 'zbus', 'fixed': ['^5.19.3', '>=6.12.0'],
             'crates': ['consumer'], 'severity': 'Unknown'}])

    def test_schedule_combines_denied_advisories(self):
        first = json.loads(self.audit_env()['REPORT'])
        other = dict(ADVISORY, id='RUSTSEC-2026-0002')
        second = {'vulnerabilities': [], 'warnings': {'unsound': [
            dict(first['vulnerabilities'][0], advisory=other, versions={'patched': ['>=2.0.0']})]}}
        output = '\n'.join(map(json.dumps, [first, first, second]))
        result = self.scheduled_report(output, ADVISORY, other)
        self.assertEqual(result.returncode, 0, result.stderr)
        issues = json.loads((self.root / 'report.json').read_text())
        self.assertEqual([(i['id'], i['fixed']) for i in issues],
                         [(ADVISORY['id'], ['>=1.1.0']), (other['id'], ['>=2.0.0'])])

    def test_schedule_rejects_incomplete_reports(self):
        valid = self.audit_env()['REPORT']
        missing = dict(ADVISORY, id='RUSTSEC-2026-0002')
        for suffix, message in [(valid, 'denied advisory RUSTSEC-2026-0002 missing'),
                                ('trailing text', 'invalid cargo-deny report on line 2'),
                                ('{"warnings": {}}', 'invalid cargo-deny report on line 2'),
                                ('{"vulnerabilities": []}', 'invalid cargo-deny report on line 2')]:
            with self.subTest(suffix=suffix):
                result = self.scheduled_report(valid + '\n' + suffix, ADVISORY, missing)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertFalse((self.root / 'report.json').exists())

    def test_ci_requires_successful_detection_for_warning(self):
        job = CI.split('\n  cargo_deny:\n')[1].split('\n  test_suite:')[0]
        self.assertIn('needs: changes', job)
        self.assertRegex(job, r'if: .*always\(\)')
        self.assertIn("needs.changes.result == 'success' && needs.changes.outputs.deny_mode", job)
        self.assertIn('name: cargo-deny (advisories + bans)', job)

    def test_release_audits_after_reuse_or_fallback_before_build(self):
        gate = RELEASE.split('\n  validation_gate:\n')[1].split('\n  build:')[0]
        step = next((s for s in gate.split('      - name:') if AUDIT in s), '')
        self.assertIn('run: ' + AUDIT, step)
        self.assertNotRegex(step, r'if:|continue-on-error:|CARGO_DENY_MODE')
        self.assertLess(gate.index('requireReleaseValidation'), gate.index(AUDIT))
        self.assertNotEqual(self.audit(command=step.split('run: ')[1].strip()).returncode, 0)

    def test_manual_publish_requires_install_and_audit(self):
        before, publish = MANUAL.split('      - name: Publish selected crates\n')
        self.assertNotIn('if:', publish.split('        run:')[0])
        self.assertNotRegex(before, r'continue-on-error:|CARGO_DENY_MODE')
        steps = before.split('\n      - ')[1:]
        checkout = next(s for s in steps if 'uses: actions/checkout@' in s)
        install = next((s for s in steps if 'tool: cargo-deny' in s), '')
        audit = next((s for s in steps if 'run: ' + AUDIT in s), '')
        for step in (install, audit):
            conditions = [line.strip() for line in step.splitlines() if line.strip().startswith('if:')]
            self.assertEqual(conditions, ["if: inputs.mode == 'publish'"])
        self.assertIn('uses: taiki-e/install-action@v2', install)
        self.assertLess(steps.index(checkout), steps.index(install))
        self.assertLess(steps.index(install), steps.index(audit))

    def test_manual_publish_stops_on_audit_failure(self):
        before = MANUAL.split('      - name: Publish selected crates\n')[0]
        # Without a preceding audit the simulated write runs unconditionally.
        step = next((s for s in before.split('\n      - ') if AUDIT in s), '')
        command = step.partition('run: ')[2].strip()
        for case, env in [('new advisory', self.audit_env()),
                          ('unreadable', self.audit_env(diagnostics='unreadable')),
                          ('clean', self.audit_env(status=0, diagnostics=CLEAN))]:
            with self.subTest(case=case):
                result = subprocess.run(['bash', '-eo', 'pipefail', '-c', command + '\necho published'],
                                        cwd=self.root, text=True, env=env, capture_output=True)
                if case == 'clean':
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn('published', result.stdout)
                else:
                    self.assertNotIn('published', result.stdout, f'{case} must stop publication')
                    self.assertNotEqual(result.returncode, 0)

    def publisher_steps(self, job):
        body = RELEASE.split(f'\n  {job}:\n')[1]
        before, publish = body.split('      - name: ' + PUBLISHERS[job], 1)
        self.assertNotIn('if:', publish.split('\n      - ')[0])
        if job == 'publish_crates':
            self.assertIn('\n    continue-on-error: true\n', before.split('    steps:')[0])
        for step in before.split('\n      - ')[1:]:
            if step.startswith('*'):
                anchor = step.split()[0][1:]
                step = RELEASE.split(f'      - &{anchor}\n')[1].split('\n      - ')[0]
            yield step

    def test_publishers_require_install_before_audit(self):
        for job in PUBLISHERS:
            with self.subTest(job=job):
                steps = list(self.publisher_steps(job))
                install = next(s for s in steps if 'tool: cargo-deny' in s)
                audit = next(s for s in steps if AUDIT in s)
                self.assertLess(steps.index(install), steps.index(audit))
                self.assertNotRegex(install, r'if:|continue-on-error:')

    def retry_release(self, job, **kwargs):
        # Run the job's audit and stand in for its first external write with a marker.
        step = next(s for s in self.publisher_steps(job) if AUDIT in s)
        self.assertNotRegex(step, r'if:|continue-on-error:|CARGO_DENY_MODE')
        command = textwrap.dedent(step.split('run: ')[1].removeprefix('|\n')).strip()
        return subprocess.run(['bash', '-eo', 'pipefail', '-c', command + '\necho published'],
                              cwd=self.root, text=True, env=self.audit_env(**kwargs), capture_output=True)

    def clean_attempt(self, job):
        result = self.retry_release(job, status=0, diagnostics=CLEAN)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('published', result.stdout)

    def test_release_retry_blocks_new_advisory(self):
        self.assertEqual(self.audit(status=0, diagnostics=CLEAN).returncode, 0)
        for job in PUBLISHERS:
            with self.subTest(job=job):
                self.clean_attempt(job)
                retry = self.retry_release(job)
                self.assertNotIn('published', retry.stdout, 'new advisory must stop publication')
                self.assertIn(ADVISORY['id'], retry.stdout)
                self.assertNotEqual(retry.returncode, 0)

    def test_release_retry_blocks_expired_exception(self):
        # Advance UTC across expiry without modifying the tagged policy.
        (self.root / 'deny.toml').write_text('[advisories]\nignore = [{ id = "RUSTSEC-2026-0001", '
                                            'reason = "temporary until 2030-01-02" }]\n')
        (self.root / 'sitecustomize.py').write_text("""import datetime, os
class Clock(datetime.datetime):
    @classmethod
    def now(cls, tz=None):
        return cls(2030, 1, int(os.environ['DAY']), tzinfo=tz)
datetime.datetime = Clock
""")
        self.env.update(PYTHONPATH=str(self.root), DAY='1')
        self.assertEqual(self.audit(status=0, diagnostics=CLEAN).returncode, 0)
        for job in PUBLISHERS:
            with self.subTest(job=job):
                self.env['DAY'] = '1'
                self.clean_attempt(job)
                self.env['DAY'] = '2'
                retry = self.retry_release(job, status=0, diagnostics=CLEAN)
                self.assertNotIn('published', retry.stdout, 'expired exception must stop publication')
                self.assertIn('future UTC date', retry.stderr)
                self.assertNotEqual(retry.returncode, 0)

    def test_release_retry_blocks_unreadable_result(self):
        for job in PUBLISHERS:
            with self.subTest(job=job):
                self.clean_attempt(job)
                retry = self.retry_release(job, diagnostics='unreadable')
                self.assertNotIn('published', retry.stdout, 'unreadable result must stop publication')
                self.assertNotEqual(retry.returncode, 0)

    def test_exception_requires_reason_and_future_expiry(self):
        for reason, allowed in (('temporary', False), ('until 2999-12-31', False),
                                ('temporary until 2000-01-01', False), ('temporary until 2999-12-31', True)):
            (self.root / 'deny.toml').write_text('[advisories]\nignore = [{ id = "RUSTSEC-2026-0001", '
                                                f'reason = "{reason}" }}]\n')
            result = subprocess.run(AUDIT.split(), cwd=self.root, capture_output=True,
                                    env=dict(self.env, STATUS='0', DIAGNOSTICS=CLEAN, REPORT='{}'))
            self.assertEqual(result.returncode == 0, allowed, reason)


if __name__ == '__main__':
    unittest.main()
