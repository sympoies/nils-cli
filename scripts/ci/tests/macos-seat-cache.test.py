#!/usr/bin/env python3
"""Contract for the macOS partition's seat-local Cargo cache."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / 'scripts/ci/macos-seat-cache.py'


class WorkflowTests(unittest.TestCase):
    def test_partition_configures_and_trims_only_the_seat_cache(self):
        workflow = (ROOT / '.github/workflows/full-validation.yml').read_text()
        partition = workflow.split('\n  test_macos_partition_p1:\n', 1)[1]
        partition = partition.split('\n  test_macos_partition_p2:\n', 1)[0]
        self.assertIn('      - name: Prepare seat build cache\n'
                      '        id: seat_cache\n'
                      "        if: runner.environment == 'self-hosted'\n"
                      '        run: python3 scripts/ci/macos-seat-cache.py prepare\n',
                      partition, 'the macOS partition does not enable the seat build cache')
        self.assertIn("if: always() && steps.seat_cache.outcome == 'success'\n"
                      '        run: python3 scripts/ci/macos-seat-cache.py trim\n', partition)
        self.assertLess(partition.index('macos-seat-cache.py prepare'),
                        partition.index('Compile and lint affected packages'))
        self.assertIn("      - name: Cache cargo\n"
                      "        if: runner.environment == 'github-hosted'\n"
                      '        uses: Swatinem/rust-cache@v2', partition)
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/main' && matrix.partition == 1"
                      " && runner.environment == 'github-hosted' }}", partition)


class CacheTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.cache = self.base / 'seat-cache'
        self.cache.mkdir()
        self.workspace = self.base / 'work'
        self.workspace.mkdir()
        (self.workspace / 'Cargo.lock').write_text('lockfile\n')
        tools = self.base / 'bin'
        tools.mkdir()
        for name, body in {
            'rustc': 'printf "%s\\n" "$TEST_RUSTC"',
            'du': 'printf "%s\\t%s\\n" "$TEST_CACHE_KIB" "$2"',
        }.items():
            tool = tools / name
            tool.write_text(f'#!/bin/sh\n{body}\n')
            tool.chmod(0o700)
        self.env = dict(os.environ, PATH=f'{tools}:{os.environ["PATH"]}',
                        GITHUB_ACTIONS='true', RUNNER_ENVIRONMENT='self-hosted',
                        RUNNER_OS='macOS', GITHUB_EVENT_NAME='merge_group',
                        GITHUB_REF='refs/heads/gh-readonly-queue/main/group',
                        GITHUB_WORKSPACE=str(self.workspace), TEST_RUSTC='rustc version 1',
                        TEST_CACHE_KIB='1', NILS_MACOS_BUILD_CACHE_ROOT=str(self.cache))
        self.job_home('first')

    def job_home(self, name):
        home = self.base / name
        self.cargo_home = home / 'cargo'
        self.cargo_home.mkdir(parents=True)
        self.github_env = home / 'github-env'
        self.github_env.touch()
        self.env.update(HOME=str(home), CARGO_HOME=str(self.cargo_home),
                        GITHUB_ENV=str(self.github_env))

    def run_cache(self, operation='prepare', **overrides):
        return subprocess.run([sys.executable, SCRIPT, operation], env=self.env | overrides,
                              cwd=self.workspace, capture_output=True, text=True)

    def prepare(self, log, **overrides):
        result = self.run_cache(**overrides)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f'Seat build cache: {log}', result.stdout)
        target = Path(self.github_env.read_text().removeprefix('CARGO_TARGET_DIR=').strip())
        self.assertTrue(target.is_dir())
        self.assertTrue(target.is_relative_to(self.cache))
        for name in ('registry', 'git'):
            self.assertTrue((self.cargo_home / name).is_symlink())
            self.assertEqual((self.cargo_home / name).resolve(), target.parent / name)
        return target

    def test_merge_group_writes_and_reuses_only_build_data(self):
        (self.cargo_home / 'config.toml').write_text('# Disposable config\n')
        target = self.prepare('cold key')
        self.assertEqual({path.name for path in target.parent.iterdir()}, {'target', 'git', 'registry'})
        (target / 'object').touch()
        (self.cargo_home / 'registry' / 'package').touch()
        self.job_home('second')
        reused = self.prepare('reusing key')
        self.assertEqual(reused, target)
        self.assertTrue((reused / 'object').is_file())
        self.assertTrue((self.cargo_home / 'registry' / 'package').is_file())
        self.assertFalse((self.cargo_home / 'config.toml').exists())

    def test_key_changes_with_lockfile_and_toolchain(self):
        original = self.prepare('cold key')
        self.job_home('different-lock')
        (self.workspace / 'Cargo.lock').write_text('different lockfile\n')
        other_lock = self.prepare('cold key')
        self.assertNotEqual(other_lock, original)
        self.job_home('different-toolchain')
        self.assertNotEqual(self.prepare('cold key', TEST_RUSTC='rustc version 2'), other_lock)

    def test_events_and_unconfigured_runner_leave_cache_untouched(self):
        # An invalid configured root makes any attempt to inspect it fail.
        invalid_root = str(self.cache / 'not-provisioned')
        for changes, code, log in (
            ({'GITHUB_EVENT_NAME': 'pull_request'}, 1, 'disabled for pull_request'),
            ({'GITHUB_EVENT_NAME': 'pull_request_target'}, 1, 'disabled for pull_request_target'),
            ({'GITHUB_EVENT_NAME': 'push', 'GITHUB_REF': 'refs/tags/v1'}, 0, 'disabled'),
            ({'GITHUB_EVENT_NAME': 'workflow_dispatch'}, 0, 'disabled'),
            ({'RUNNER_ENVIRONMENT': 'github-hosted'}, 0, 'disabled'),
            ({'NILS_MACOS_BUILD_CACHE_ROOT': ''}, 0, 'not configured'),
        ):
            with self.subTest(changes=changes):
                env = {'NILS_MACOS_BUILD_CACHE_ROOT': invalid_root} | changes
                for operation in ('prepare', 'trim'):
                    result = self.run_cache(operation, **env)
                    self.assertEqual(result.returncode, code, result.stderr)
                    self.assertIn(f'Seat build cache: {log}', result.stdout + result.stderr)
                self.assertEqual(list(self.cache.iterdir()), [])
                self.assertEqual(list(self.cargo_home.iterdir()), [])
                self.assertEqual(self.github_env.read_text(), '')

    def test_full_validation_on_main_reuses_the_cache(self):
        original = self.prepare('cold key')
        for event in ('schedule', 'workflow_dispatch'):
            with self.subTest(event=event):
                self.job_home(event)
                self.assertEqual(self.prepare('reusing key', GITHUB_EVENT_NAME=event,
                                              GITHUB_REF='refs/heads/main'), original)

    def test_size_cap_and_weekly_wipe_only_remove_cache_entries(self):
        unrelated = self.cache / 'unrelated'
        unrelated.touch()
        target = self.prepare('cold key')
        for size, should_exist in (('31457280', True), ('31457281', False)):
            result = self.run_cache('trim', TEST_CACHE_KIB=size)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(target.exists(), should_exist)
        self.assertIn('Seat build cache: exceeded 30 GiB', result.stdout)
        self.job_home('after-trim')
        target = self.prepare('cold key')
        self.assertNotEqual(self.run_cache('wipe').returncode, 0)
        self.assertTrue(target.exists())
        result = self.run_cache('wipe', GITHUB_ACTIONS='')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('Seat build cache: wiped', result.stdout)
        self.assertFalse(target.exists())
        self.assertTrue(unrelated.is_file())


if __name__ == '__main__':
    unittest.main()
