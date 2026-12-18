#!/usr/bin/env python3
"""Exercise the shared-target replacement guard (sympoies/nils-cli#2697)."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


REPO = Path(__file__).resolve().parents[3]
GUARD = REPO / 'scripts/ci/lib/target_guard.py'


def write_exec(path, content, mtime_ns):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)
    path.chmod(0o755)
    os.utime(path, ns=(mtime_ns, mtime_ns))


class TargetGuardTest(unittest.TestCase):
    def setUp(self):
        self._temp = tempfile.TemporaryDirectory(prefix='target-guard-')
        self.addCleanup(self._temp.cleanup)
        self.root = Path(self._temp.name)
        self.target = self.root / 'target'
        self.snapshot_file = self.root / 'snapshot.json'
        self.bin = self.target / 'debug/agent-session'
        self.test_bin = self.target / 'debug/deps/agent_session-0123abcd'
        write_exec(self.bin, 'bin-v1', 1_000_000_000)
        write_exec(self.test_bin, 'test-v1', 1_000_000_000)

    def guard(self, *args):
        return subprocess.run(
            [sys.executable, str(GUARD), *args], text=True,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False)

    def snapshot(self):
        result = self.guard(
            'snapshot', '--target-dir', str(self.target), '--out', str(self.snapshot_file))
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_unchanged_target_verifies(self):
        self.snapshot()
        result = self.guard('verify', str(self.snapshot_file))
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_replaced_binary_is_reported_as_shared_target_replaced(self):
        self.snapshot()
        write_exec(self.bin, 'bin-from-another-worktree', 2_000_000_000)
        result = self.guard('verify', str(self.snapshot_file))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('shared target replaced', result.stdout)
        self.assertIn('debug/agent-session', result.stdout)

    def test_replaced_test_executable_is_reported(self):
        self.snapshot()
        write_exec(self.test_bin, 'test-from-another-worktree', 2_000_000_000)
        result = self.guard('verify', str(self.snapshot_file))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('shared target replaced', result.stdout)
        self.assertIn('debug/deps/agent_session-0123abcd', result.stdout)

    def test_replaced_test_executable_in_package_build_layout_is_reported(self):
        # Cargo 1.100 builds lib test executables under build/<pkg>/<hash>/out
        # with no deps/ directory.
        nested = self.target / 'debug/build/agent_session/0123abcd/out/agent_session-4567ef01'
        write_exec(nested, 'test-v1', 1_000_000_000)
        self.snapshot()
        write_exec(nested, 'test-from-another-worktree', 2_000_000_000)
        result = self.guard('verify', str(self.snapshot_file))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('shared target replaced', result.stdout)
        self.assertIn('debug/build/agent_session/0123abcd/out/agent_session-4567ef01', result.stdout)

    def test_removed_test_executable_in_package_build_layout_is_reported(self):
        nested = self.target / 'debug/build/agent_session/0123abcd/out/agent_session-4567ef01'
        write_exec(nested, 'test-v1', 1_000_000_000)
        self.snapshot()
        nested.unlink()
        result = self.guard('verify', str(self.snapshot_file))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('removed: debug/build/agent_session/0123abcd/out/agent_session-4567ef01', result.stdout)

    def test_build_script_output_directories_are_not_scanned(self):
        # build/<pkg>-<hash>/out holds build-script output, not tests under test.
        generated = self.target / 'debug/build/agent_session-0123abcd/out/generated-tool'
        write_exec(generated, 'generated-v1', 1_000_000_000)
        self.snapshot()
        write_exec(generated, 'generated-v2', 2_000_000_000)
        result = self.guard('verify', str(self.snapshot_file))
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_removed_binary_is_reported(self):
        self.snapshot()
        self.bin.unlink()
        result = self.guard('verify', str(self.snapshot_file))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('shared target replaced', result.stdout)
        self.assertIn('debug/agent-session', result.stdout)

    def test_non_executable_artifacts_are_ignored(self):
        rlib = self.target / 'debug/deps/libfoo-0123abcd.rlib'
        write_exec(rlib, 'rlib-v1', 1_000_000_000)
        dep_info = self.target / 'debug/deps/agent_session-0123abcd.d'
        dep_info.write_text('deps-v1')
        self.snapshot()
        write_exec(rlib, 'rlib-v2', 2_000_000_000)
        dep_info.write_text('deps-v2')
        self.test_bin.with_name('fresh-0123abcd').write_text('not-executable')
        result = self.guard('verify', str(self.snapshot_file))
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_owned_target_replacement_is_reported_but_not_refused(self):
        # #4354: a worktree-owned target's executables can be relinked by the
        # gate's own build between snapshot and verify; that is not a
        # shared-target collision, so the run continues with a report.
        self.snapshot()
        write_exec(self.bin, 'bin-relinked-in-gate', 2_000_000_000)
        result = self.guard(
            'verify', str(self.snapshot_file), '--step', 'workspace doc tests',
            '--worktree-build-dir', str(self.target))
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn('worktree-owned target', result.stdout)
        self.assertIn('workspace doc tests', result.stdout)
        self.assertIn('debug/agent-session', result.stdout)

    def test_owned_target_verify_refreshes_its_baseline(self):
        self.snapshot()
        write_exec(self.bin, 'bin-relinked-in-gate', 2_000_000_000)
        first = self.guard(
            'verify', str(self.snapshot_file), '--step', 'tests (nils-agent-session)',
            '--worktree-build-dir', str(self.target))
        self.assertEqual(first.returncode, 0, first.stdout)
        # The reported rewrite left the baseline; a later step still sees a new
        # rewrite and nothing from the reported one.
        second = self.guard(
            'verify', str(self.snapshot_file), '--step', 'doc tests (nils-agent-session)',
            '--worktree-build-dir', str(self.target))
        self.assertEqual(second.returncode, 0, second.stdout)
        self.assertNotIn('debug/agent-session', second.stdout)
        write_exec(self.test_bin, 'test-relinked-in-gate', 3_000_000_000)
        third = self.guard(
            'verify', str(self.snapshot_file), '--step', 'doc tests (nils-agent-session)',
            '--worktree-build-dir', str(self.target))
        self.assertEqual(third.returncode, 0, third.stdout)
        self.assertIn('debug/deps/agent_session-0123abcd', third.stdout)
        self.assertNotIn('debug/agent-session', third.stdout)

    def test_shared_target_replacement_with_step_names_the_step(self):
        self.snapshot()
        write_exec(self.bin, 'bin-from-another-worktree', 2_000_000_000)
        result = self.guard(
            'verify', str(self.snapshot_file), '--step', 'workspace doc tests')
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('shared target replaced', result.stdout)
        self.assertIn('changed during gate step: workspace doc tests', result.stdout)
        self.assertIn('debug/agent-session', result.stdout)

    def test_different_worktree_build_dir_keeps_refusing(self):
        # Only the current worktree's recorded build directory is owned; any
        # other directory keeps the shared-target refusal.
        self.snapshot()
        write_exec(self.bin, 'bin-from-another-worktree', 2_000_000_000)
        result = self.guard(
            'verify', str(self.snapshot_file),
            '--worktree-build-dir', str(self.root / 'another-build'))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('shared target replaced', result.stdout)

    def test_recorded_build_symlink_to_shared_target_keeps_refusing(self):
        build = self.root / 'build'
        build.symlink_to(self.target, target_is_directory=True)
        self.snapshot()
        write_exec(self.bin, 'shared-rewrite', 2_000_000_000)
        result = self.guard('verify', str(self.snapshot_file),
                            '--worktree-build-dir', str(build))
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('shared target replaced', result.stdout)
        self.assertIn('debug/agent-session', result.stdout)

    def test_owned_binary_return_is_reported_once(self):
        self.snapshot()
        verify = ('verify', str(self.snapshot_file), '--worktree-build-dir', str(self.target))
        self.bin.unlink()
        removed = self.guard(*verify, '--step', 'suite')
        self.assertEqual(removed.returncode, 0, removed.stdout)
        self.assertIn('removed: debug/agent-session', removed.stdout)
        missing = self.guard(*verify, '--step', 'next suite')
        self.assertEqual(missing.returncode, 0, missing.stdout)
        self.assertNotIn('debug/agent-session', missing.stdout)

        write_exec(self.bin, 'bin-v1', 1_000_000_000)
        returned = self.guard(*verify, '--step', 'docs')
        self.assertEqual(returned.returncode, 0, returned.stdout)
        self.assertIn('replaced: debug/agent-session', returned.stdout)
        self.assertIn('changed during gate step: docs', returned.stdout)
        unchanged = self.guard(*verify, '--step', 'next docs')
        self.assertEqual(unchanged.returncode, 0, unchanged.stdout)
        self.assertNotIn('debug/agent-session', unchanged.stdout)

    def test_missing_target_dir_snapshots_empty(self):
        result = self.guard(
            'snapshot', '--target-dir', str(self.root / 'absent'),
            '--out', str(self.snapshot_file))
        self.assertEqual(result.returncode, 0, result.stdout)
        result = self.guard('verify', str(self.snapshot_file))
        self.assertEqual(result.returncode, 0, result.stdout)


if __name__ == '__main__':
    unittest.main()
