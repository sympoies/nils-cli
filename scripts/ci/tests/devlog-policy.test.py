#!/usr/bin/env python3
"""Repository devlog policy, through the contributor docs gate and real CLI."""
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
VERIFY = 'scripts/ci/nils-cli-verification.sh'


class DevlogPolicy(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='devlog-policy-')
        self.addCleanup(self.tmp.cleanup)
        self.repo = Path(self.tmp.name)
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(('GIT_', 'FORGE_IDENTITY_', 'GITHUB_'))}
        self.env.update(DEVLOG_LAYOUT='fragments', NILS_CLI_DEVLOG_BASE='main')
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'Test Author')
        self.git('config', 'user.email', 'author@example.invalid')
        self.git('config', 'commit.gpgsign', 'false')
        self.write('docs/devlog/README.md', '# Development log\n\n## Months\n\n- [2020-01](2020-01.md)\n')
        self.write('docs/devlog/2020-01.md', '# Development log - 2020-01\n')
        for path in (VERIFY, 'scripts/ci/test-env.sh', 'scripts/ci/lib/node-scope.sh', 'scripts/ci/lib/ci-build-guard.sh',
                     'scripts/ci/devlog-check.py', 'scripts/ci/nils-cli-local-fast.sh',
                     'scripts/ci/lib/doc_classify.py', 'scripts/ci/lib/sibling_bins.py',
                     'scripts/dev-env.sh',
                     'scripts/ci/fold-devlog.sh'):
            if (ROOT / path).exists():
                self.write(path, (ROOT / path).read_text())
        for name in ('docs-placement-audit.sh', 'docs-hygiene-audit.sh',
                     'own-compat-audit.sh',
                     'markdownlint-audit.sh', 'cli-output-contract-lint.sh',
                     'forge-cli-fixture-lint.sh', 'docs-prose-audit.sh',
                     'tests/docs-prose-audit.test.sh'):
            self.write('scripts/ci/' + name, '#!/usr/bin/env bash\nexit 0\n')
        for name in ('public-boundary-audit.py', 'tests/public-boundary-audit.test.py'):
            self.write('scripts/ci/' + name, 'raise SystemExit(0)\n')
        self.commit('Baseline')
        self.git('switch', '-q', '-c', 'chore/change')

    def write(self, path, content):
        target = self.repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content)

    def run_cmd(self, *args, check=True):
        return subprocess.run(args, cwd=self.repo, env=self.env, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=check)

    def git(self, *args):
        return self.run_cmd('git', *args).stdout.strip()

    def commit(self, subject):
        self.git('add', '.')
        self.git('commit', '-qm', subject)

    def new(self, slug, date='2020-01-02'):
        self.run_cmd('devlog', 'new', '--date', date, '--slug', slug, '--title', slug,
                     '--result', 'An outcome.', '--why', 'A reason.', '--evidence', 'A check.')

    def gate(self):
        return self.run_cmd('bash', VERIFY, '--docs-only', check=False)

    def merge_group_event(self, base):
        event = self.repo / '.git/merge-group.json'
        event.write_text(json.dumps({'merge_group': {
            'base_sha': base,
            'head_sha': self.git('rev-parse', 'HEAD'),
        }}))
        self.env.update(GITHUB_EVENT_NAME='merge_group', GITHUB_EVENT_PATH=str(event))

    def test_docs_gate_rejects_month_edit(self):
        self.write('docs/devlog/2020-01.md', '# Development log - 2020-01\n\nChanged history.\n')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('month-file-changed', result.stdout)


    def test_docs_gate_rejects_committed_month_edit(self):
        self.write('docs/devlog/2020-01.md', '# Development log - 2020-01\n\nChanged history.\n')
        self.commit('Committed month edit')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('month-file-changed', result.stdout)

    def accepted_fragment(self, slug):
        self.git('switch', '-q', 'main')
        self.new(slug)
        self.commit('Accepted fragment')
        self.git('switch', '-q', '-c', 'chore/' + slug)
        return self.repo / f'docs/devlog/pending/2020-01-02-{slug}.md'

    def test_committed_fragment_edit_is_rejected(self):
        path = self.accepted_fragment('committed-edit')
        path.write_text(path.read_text().replace('An outcome.', 'Changed outcome.'))
        self.commit('Committed fragment edit')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('fragment-modified', result.stdout)

    def test_committed_fragment_delete_is_rejected(self):
        path = self.accepted_fragment('committed-delete')
        path.unlink()
        self.commit('Committed fragment deletion')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('fragment-deleted', result.stdout)

    def test_local_fast_preserves_explicit_base_for_docs_checks(self):
        self.new('local-fast')
        self.env.pop('NILS_CLI_DEVLOG_BASE')
        result = self.run_cmd('bash', 'scripts/ci/nils-cli-local-fast.sh', '--base', 'main',
                              '--changed-file', 'docs/devlog/pending/2020-01-02-local-fast.md',
                              check=False)
        self.assertEqual(result.returncode, 0, result.stdout)
        path = self.repo / 'docs/devlog/2020-01.md'
        path.write_text(path.read_text() + '\nChanged history.\n')
        result = self.run_cmd('bash', 'scripts/ci/nils-cli-local-fast.sh', '--base', 'main',
                              '--changed-file', 'docs/devlog/2020-01.md', check=False)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('month-file-changed', result.stdout)

    def test_fragments_merge_without_shared_files(self):
        self.new('first')
        self.commit('First fragment')
        first = self.git('rev-parse', 'HEAD')
        self.git('switch', '-q', '-c', 'chore/other', 'main')
        self.new('second')
        self.commit('Second fragment')
        self.git('merge', '--no-edit', first)
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(len(list((self.repo / 'docs/devlog/pending').glob('*.md'))), 2)
        self.assertEqual(self.git('diff', 'main', '--', 'docs/devlog/2020-01.md',
                                  'docs/devlog/README.md'), '')

    def test_merged_fragment_is_immutable(self):
        self.git('switch', '-q', 'main')
        self.new('merged')
        self.commit('Merged fragment')
        self.git('switch', '-q', 'chore/change')
        self.git('merge', '--ff-only', 'main')
        path = self.repo / 'docs/devlog/pending/2020-01-02-merged.md'
        path.write_text(path.read_text().replace('An outcome.', 'Changed outcome.'))
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('fragment-modified', result.stdout)

    def test_maintenance_fold_is_exact_and_idempotent(self):
        self.git('switch', '-q', 'main')
        self.new('accepted')
        self.new('retained', date='2099-01-01')
        self.commit('Accepted fragments')
        self.git('switch', '-q', '-c', 'chore/devlog-fold-2026-10-20')
        self.run_cmd('devlog', 'fold')
        first = (self.repo / 'docs/devlog/2020-01.md').read_bytes()
        self.run_cmd('devlog', 'fold')
        self.assertEqual((self.repo / 'docs/devlog/2020-01.md').read_bytes(), first)
        self.commit('chore(devlog): fold accepted fragments')
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(first.count(b'## 2020-01-02 - accepted'), 1)
        path = self.repo / 'docs/devlog/2020-01.md'
        path.write_bytes(first + b'\nUnrelated history edit.\n')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('differ from deterministic fold', result.stdout)

    def test_fold_branch_without_canonical_commit_cannot_fold(self):
        self.git('switch', '-q', 'main')
        self.new('accepted')
        self.commit('Accepted fragment')
        self.git('switch', '-q', '-c', 'chore/devlog-fold-2026-10-20')
        self.run_cmd('devlog', 'fold')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('month-file-changed', result.stdout)

    def test_fold_cannot_hide_staged_history_edit(self):
        self.git('switch', '-q', '-c', 'chore/devlog-fold-2026-10-20')
        self.git('commit', '--allow-empty', '-qm', 'chore(devlog): fold accepted fragments')
        path = self.repo / 'docs/devlog/2020-01.md'
        original = path.read_bytes()
        path.write_bytes(original + b'\nHidden staged edit.\n')
        self.git('add', 'docs/devlog/2020-01.md')
        path.write_bytes(original)
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('exact fold', result.stdout)

    def accepted_fold(self):
        self.git('switch', '-q', 'main')
        self.new('accepted')
        self.commit('Accepted fragment')
        self.git('switch', '-q', '-c', 'chore/devlog-fold-fixture')
        self.run_cmd('devlog', 'fold')
        self.commit('chore(devlog): fold accepted fragments')
        path = self.repo / 'docs/devlog/2020-01.md'
        return path, path.read_bytes()

    def test_real_fold_cannot_hide_staged_history_edit(self):
        path, folded = self.accepted_fold()
        path.write_bytes(folded + b'\nHidden staged edit.\n')
        self.git('add', 'docs/devlog/2020-01.md')
        path.write_bytes(folded)
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('staged or committed devlog', result.stdout)

    def test_real_fold_cannot_hide_committed_history_edit(self):
        path, folded = self.accepted_fold()
        path.write_bytes(folded + b'\nHidden committed edit.\n')
        self.commit('chore(devlog): fold accepted fragments')
        path.write_bytes(folded)
        self.git('add', 'docs/devlog/2020-01.md')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('staged or committed devlog', result.stdout)

    def test_maintainer_preparation_script_folds_without_committing(self):
        self.git('switch', '-q', 'main')
        self.new('accepted')
        self.new('future', date='2099-01-01')
        self.commit('Accepted fragments')
        self.git('switch', '-q', '-c', 'chore/devlog-fold-2026-10-20')
        before = self.git('rev-parse', 'HEAD')
        self.run_cmd('bash', 'scripts/ci/fold-devlog.sh')
        self.assertEqual(self.git('rev-parse', 'HEAD'), before)
        self.assertFalse((self.repo / 'docs/devlog/pending/2020-01-02-accepted.md').exists())
        self.assertTrue((self.repo / 'docs/devlog/pending/2099-01-01-future.md').exists())
        self.assertIn('## 2020-01-02 - accepted',
                      (self.repo / 'docs/devlog/2020-01.md').read_text())
        self.commit('chore(devlog): fold accepted fragments')
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.run_cmd('bash', 'scripts/ci/fold-devlog.sh')
        self.assertEqual(self.git('status', '--porcelain'), '')

    def test_fold_cutoff_is_utc_independent_of_caller_timezone(self):
        now = datetime.now(timezone.utc)
        today = now.date()
        yesterday = today - timedelta(days=1)
        self.git('switch', '-q', 'main')
        self.new('utc-yesterday', date=str(yesterday))
        self.new('utc-today', date=str(today))
        self.commit('Accepted fragments around UTC cutoff')
        self.git('switch', '-q', '-c', 'chore/devlog-fold-cutoff')
        # Choose a caller day different from UTC at any time of day.
        self.env['TZ'] = 'Etc/GMT-14' if now.hour >= 10 else 'Etc/GMT+12'
        self.run_cmd('bash', 'scripts/ci/fold-devlog.sh')
        self.assertFalse((self.repo / f'docs/devlog/pending/{yesterday}-utc-yesterday.md').exists())
        self.assertTrue((self.repo / f'docs/devlog/pending/{today}-utc-today.md').exists())
        self.commit('chore(devlog): fold accepted fragments')
        self.env['TZ'] = 'UTC-24'  # POSIX offset: caller is always one date ahead of UTC.
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_fold_ahead_of_utc_is_rejected_even_in_that_timezone(self):
        today = datetime.now(timezone.utc).date()
        self.git('switch', '-q', 'main')
        self.new('utc-today', date=str(today))
        self.commit('Accepted fragment at UTC cutoff')
        self.git('switch', '-q', '-c', 'chore/devlog-fold-ahead')
        # Unlike real-world offsets, +24 hours is ahead at every UTC hour.
        self.env['TZ'] = 'UTC-24'
        self.run_cmd('devlog', 'fold')
        self.assertFalse((self.repo / f'docs/devlog/pending/{today}-utc-today.md').exists())
        self.commit('chore(devlog): fold accepted fragments')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('differ from deterministic fold', result.stdout)

    def test_fold_passes_pr_and_merge_queue_snapshots(self):
        self.git('switch', '-q', 'main')
        self.new('accepted')
        self.commit('Accepted fragment')
        branch = 'chore/devlog-fold-release-123'
        self.git('switch', '-q', '-c', branch)
        self.run_cmd('devlog', 'fold')
        self.commit('chore(devlog): fold accepted fragments')
        fold = self.git('rev-parse', 'HEAD')
        self.git('switch', '-q', '-c', 'ci/pr', 'main')
        self.git('merge', '--no-ff', '-m', 'PR merge snapshot', fold)
        self.env.update(GITHUB_EVENT_NAME='pull_request', GITHUB_HEAD_REF=branch)
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)
        base = self.git('rev-parse', 'main')
        self.merge_group_event(base)
        self.env.pop('GITHUB_HEAD_REF')
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.git('switch', '-q', '-c', 'ci/queue', 'main')
        self.git('merge', '--squash', fold)
        self.commit('chore(devlog): fold accepted fragments (#123)')
        self.merge_group_event(base)
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)

    FUTURE = '2999-01-01'

    def queue_fold(self, edit=None):
        """Squash a fold onto a main that gained a retained fragment after preparation."""
        self.git('switch', '-q', 'main')
        self.new('accepted')
        self.new('retained-a', date=self.FUTURE)
        self.commit('Fragments')
        self.git('switch', '-q', '-c', 'chore/devlog-fold-release-123')
        self.run_cmd('devlog', 'fold')
        if edit:
            edit(self.repo / 'docs/devlog/README.md')
        self.commit('chore(devlog): fold accepted fragments')
        fold = self.git('rev-parse', 'HEAD')
        self.git('switch', '-q', 'main')
        self.new('landed-first', date='2999-01-02')
        self.commit('Fragment merged before the fold')
        base = self.git('rev-parse', 'main')
        self.git('switch', '-q', '-c', 'ci/queue', 'main')
        self.git('merge', '--squash', fold)
        self.commit('chore(devlog): fold accepted fragments (#123)')
        self.merge_group_event(base)
        return self.gate()

    def test_fold_stays_valid_when_a_fragment_merges_first(self):
        # The landed fragment stays pending in its file but is not in the
        # fold's generated index; the queue must still admit the fold.
        result = self.queue_fold()
        self.assertEqual(result.returncode, 0, result.stdout)
        readme = (self.repo / 'docs/devlog/README.md').read_text()
        self.assertIn('retained-a', readme)
        self.assertNotIn('landed-first', readme)

    def assert_index_edit_rejected(self, edit):
        result = self.queue_fold(edit)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('differ from deterministic fold', result.stdout)

    def test_fold_index_cannot_list_a_fragment_that_is_not_pending(self):
        self.assert_index_edit_rejected(lambda p: p.write_text(
            p.read_text() + '- [2999-01-09-invented](pending/2999-01-09-invented.md)\n'))

    def test_fold_index_cannot_gain_text_after_the_entries(self):
        self.assert_index_edit_rejected(lambda p: p.write_text(p.read_text() + '\nArbitrary text.\n'))

    def test_fold_index_cannot_lose_its_pending_marker(self):
        self.assert_index_edit_rejected(lambda p: p.write_text(
            p.read_text().replace('<!-- devlog-pending-index -->\n', '')))

    def test_release_merge_group_uses_folded_base_when_remote_ref_lags(self):
        self.accepted_fold()
        folded = self.git('rev-parse', 'HEAD')
        approved = self.git('rev-parse', 'main')
        self.git('update-ref', 'refs/remotes/origin/main', approved)
        self.git('switch', '-q', '-c', 'chore/release-1-2-3', approved)
        self.write('Cargo.toml', '[workspace.package]\nversion = "1.2.3"\n')
        self.commit('chore(release): bump cli versions to 1.2.3')
        self.git('switch', '-q', '--detach', folded)
        self.git('merge', '--squash', 'chore/release-1-2-3')
        self.commit('chore(release): bump cli versions to 1.2.3 (#123)')
        self.env.pop('NILS_CLI_DEVLOG_BASE')
        self.merge_group_event(folded)
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_merge_group_rejects_fragment_deletion_and_month_edit(self):
        fragment = self.accepted_fragment('accepted-in-base')
        base = self.git('rev-parse', 'main')
        self.env['NILS_CLI_DEVLOG_BASE'] = 'chore/change'
        for finding in ('fragment-deleted', 'month-file-changed'):
            with self.subTest(finding=finding):
                self.git('switch', '-q', '--detach', base)
                if finding == 'fragment-deleted':
                    fragment.unlink()
                else:
                    month = self.repo / 'docs/devlog/2020-01.md'
                    month.write_text(month.read_text() + '\nChanged history.\n')
                self.commit('Ordinary queued devlog edit')
                self.merge_group_event(base)
                result = self.gate()
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertIn(finding, result.stdout)

    def test_scheduled_default_branch_check_needs_no_pr_base(self):
        self.git('switch', '-q', '--detach', 'main')
        self.env.update(GITHUB_EVENT_NAME='schedule', NILS_CLI_DEVLOG_BASE='missing-base')
        result = self.gate()
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_feature_fold_and_unavailable_base_fail(self):
        self.git('switch', '-q', 'main')
        self.new('accepted')
        self.commit('Accepted fragment')
        self.git('switch', '-q', 'chore/change')
        self.git('merge', '--ff-only', 'main')
        self.run_cmd('devlog', 'fold')
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('month-file-changed', result.stdout)
        self.env['NILS_CLI_DEVLOG_BASE'] = 'missing-base'
        result = self.gate()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('missing-base', result.stdout)


if __name__ == '__main__':
    unittest.main()
