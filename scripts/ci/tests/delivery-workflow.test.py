#!/usr/bin/env python3
"""Delivery DAG contracts and shell dispatch without compilers or hosted jobs."""
import importlib.util
import json
from pathlib import Path
import re
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location('ci_fixtures', Path(__file__).with_name('merge-plan-ci.test.py'))
fixtures = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixtures)


def workflow(name):
    return (ROOT / '.github/workflows' / name).read_text()


def seat():
    return "vars.NILS_MACOS_RUNNER || '\"macos-15\"'"


def partition_runner(on_seat_first):
    # Wave 0 and wave 2 put partition 2 on the seat; waves 1 and 3 move it to hosted.
    if on_seat_first:
        return f"runs-on: ${{{{ fromJSON(matrix.partition == 2 && {seat()}) }}}}"
    return f"runs-on: ${{{{ fromJSON(matrix.partition == 2 && '\"macos-15\"' || {seat()}) }}}}"


def job(text, name):
    return re.split(r'\n  [a-z0-9_]+:\n', text.split(f'\n  {name}:\n', 1)[1], maxsplit=1)[0]


def cache_step(section):
    return next(step for step in section.split('      - name: ') if 'Swatinem/rust-cache' in step)


# rust-cache hashes every environment variable whose name starts with one of
# these prefixes into its restore key.
CACHE_ENV_PREFIXES = ('CARGO', 'CC', 'CFLAGS', 'CXX', 'CMAKE', 'RUST')


def rust_cache_blocks(text):
    lines = text.splitlines()
    for index, line in enumerate(lines):
        if 'Swatinem/rust-cache' not in line:
            continue
        block = []
        for follow in lines[index + 1:]:
            stripped = follow.strip()
            if stripped.startswith('- ') or (stripped and not follow.startswith(' ')):
                break
            block.append(follow)
        yield '\n'.join(block)


def workflow_cache_env(text):
    # The workflow-level `env:` block, limited to the variables rust-cache hashes.
    block = re.search(r'(?m)^env:\n((?:^  \S.*\n)*)', text)
    values = {}
    for line in (block.group(1).splitlines() if block else []):
        name, _, value = line.strip().partition(':')
        if name.startswith(CACHE_ENV_PREFIXES):
            values[name] = value.strip().strip('"\'')
    return values


class DeliveryTests(unittest.TestCase):
    def test_junit_uploads_are_advisory_but_tests_and_coverage_block(self):
        for filename, junit_count, coverage_count in [('ci.yml', 1, 0), ('full-validation.yml', 3, 3)]:
            steps = re.split(r'(?m)^      - ', workflow(filename))[1:]
            uploads = [step for step in steps if 'uses: actions/upload-artifact@' in step]
            junit = [step for step in uploads if 'junit.xml' in step]
            coverage = [step for step in uploads if 'name: coverage-' in step]
            self.assertEqual(len(junit), junit_count)
            self.assertEqual(len(coverage), coverage_count)
            for step in junit:
                with self.subTest(workflow=filename, upload=step.splitlines()[0]):
                    self.assertRegex(step, r'(?m)^        continue-on-error: true$')
            tests = [step for step in steps if step.startswith((
                'name: Nils CLI checks', 'name: Nextest partition', 'name: Require agent-session cgroup containment',
                'name: Test isolation guard'))]
            self.assertEqual(len(tests), 2 if filename == 'ci.yml' else 4)
            for step in tests + coverage:
                self.assertNotIn('continue-on-error:', step, step.splitlines()[0])

    def test_release_queue_runs_shared_full_validation_beside_the_required_linux_check(self):
        ci = workflow('ci.yml')
        self.assertNotIn('\n  test_macos:', ci)
        self.assertNotIn('deferred-full', ci)
        self.assertNotIn('\n  coverage:', ci)
        full = job(ci, 'full_validation')
        self.assertIn("github.event_name == 'schedule'", full)
        self.assertIn("github.event_name == 'workflow_dispatch'", full)
        self.assertIn("github.ref == 'refs/heads/main'", full)
        self.assertIn('uses: ./.github/workflows/full-validation.yml', full)
        self.assertIn('needs: changes', full)
        # A cancelled run must not start the called workflow; a failure still does.
        self.assertIn('!cancelled()', full)
        self.assertNotIn('always()', full)
        self.assertIn("github.event_name == 'merge_group'", full)
        self.assertIn("needs.changes.result == 'success'", full)
        linux = job(ci, 'test_suite')
        # The required Linux check overlaps full validation and waits for its final gate last.
        self.assertIn('needs: changes\n', linux)
        self.assertEqual(re.findall(r'^    needs: .*$', linux, re.M), ['    needs: changes'])
        self.assertIn('Require exact-commit queue validation', linux)
        self.assertIn('waitForValidatedCommit', linux)
        self.assertLess(linux.index('Nils CLI checks'), linux.index('Require exact-commit queue validation'))
        self.assertIn('timeout-minutes: 220', linux)

    def test_macos_clippy_runs_in_one_queue_partition(self):
        full = workflow('full-validation.yml')
        macos = job(full, 'test_macos_partition_p1')
        self.assertNotIn('macos_clippy', full)
        self.assertIn('partition: [1]', macos)
        self.assertIn('partition: [2]', job(full, 'test_macos_partition_p2'))
        self.assertIn('ref: ${{ github.sha }}', macos)
        self.assertIn('fetch-depth: 0', macos)
        self.assertIn('components: llvm-tools-preview, clippy', macos)
        lint = next(step for step in macos.split('      - name: ')
                    if 'python3 scripts/ci/nils-cli-macos-clippy.py' in step)
        self.assertIn("if: github.event_name == 'merge_group' && matrix.partition == 1", lint)
        self.assertIn('timeout-minutes: 30', lint)
        self.assertNotIn('continue-on-error', lint)
        self.assertIn('name: merge-validation-macos-clippy', macos)

    def test_mailbox_uses_macos_15(self):
        self.assertIn('runs-on: macos-15\n', workflow('mailbox-macos.yml'))

    def test_plain_cache_is_warmed_on_main_only(self):
        full = workflow('full-validation.yml')
        warm = job(full, 'macos_plain_cache')
        for text in ('runs-on: macos-15', "github.ref == 'refs/heads/main'", "github.event_name == 'schedule'",
                     "github.event_name == 'workflow_dispatch'", 'shared-key: macos-test-nextest',
                     "runner.environment == 'github-hosted'", 'cargo nextest run --locked --profile ci --workspace --no-run',
                     'cargo clippy --locked --workspace --all-targets --all-features',
                     'persist-credentials: false', 'ref: ${{ github.sha }}'):
            self.assertIn(text, warm)
        self.assertIn("github.workflow == 'CI'", warm)
        for event in ('merge_group', 'pull_request', 'refs/tags'):
            self.assertNotIn(event, warm)
        for name in ('gate', 'macos_check', 'macos_retry_plan_p1'):
            self.assertNotIn('macos_plain_cache', job(full, name))

    def test_macos_cache_variants_use_distinct_shared_keys(self):
        # rust-cache reads its `key` input only when `shared-key` is unset. A `key`
        # set beside a `shared-key` never reaches the key, so both macOS variants
        # would collapse into one namespace and the plain and instrumented runs
        # would overwrite each other's cache.
        full = workflow('full-validation.yml')
        steps = {name: cache_step(job(full, name)) for name in ('macos_plain_cache', 'test_macos_partition_p1')}
        for name, step in steps.items():
            self.assertNotRegex(step, r'(?m)^ {8}key: ', f'{name} sets an inert key input')
        self.assertIn('shared-key: macos-test-nextest', steps['macos_plain_cache'])
        # Assert the whole expression: checking the two namespaces separately
        # would still pass with the branches reversed, which silently points an
        # ordinary merge group at the instrumented cache.
        self.assertIn("shared-key: ${{ inputs.macos_partitions_only && 'macos-test-nextest'"
                      " || 'macos-test-llvm-cov' }}", steps['test_macos_partition_p1'])

    def test_no_rust_cache_step_pairs_a_key_input_with_a_shared_key(self):
        # An inert `key` beside a `shared-key` fails silently, so no rust-cache
        # step may set both, and the retired bare `macos-test` namespace is gone.
        for path in sorted((ROOT / '.github/workflows').glob('*.yml')):
            text = path.read_text()
            for block in rust_cache_blocks(text):
                if 'shared-key:' in block:
                    self.assertNotRegex(block, r'(?m)^ *key: ',
                                        f'{path.name} pairs an inert key input with shared-key')
            self.assertNotIn('shared-key: macos-test\n', text,
                             f'{path.name} uses the retired macos-test namespace')

    def test_macos_namespace_consumers_hash_the_same_environment(self):
        # rust-cache folds every CARGO/CC/CFLAGS/CXX/CMAKE/RUST variable into its
        # restore key. A workflow restoring a namespace another workflow saves has
        # to hash the same environment, or its restore key never matches.
        full = workflow_cache_env(workflow('full-validation.yml'))
        self.assertIn('CARGO_BUILD_JOBS', full, 'the warmer no longer sets a hashed variable')
        consumers = 0
        for path in sorted((ROOT / '.github/workflows').glob('*.yml')):
            text = path.read_text()
            if any('shared-key: macos-test' in block for block in rust_cache_blocks(text)):
                consumers += 1
                self.assertEqual(full, workflow_cache_env(text),
                                 f'{path.name} hashes a different macOS cache environment')
        self.assertGreaterEqual(consumers, 2, 'no consumer of the macos-test namespace')

    def test_mailbox_macos_cache_restores_the_plain_namespace(self):
        step = cache_step(job(workflow('mailbox-macos.yml'), 'mailbox_any_unread'))
        self.assertIn('shared-key: macos-test-nextest', step)
        self.assertIn('save-if: false', step)

    def test_nightly_failures_open_or_update_the_tracker_issue(self):
        report = job(workflow('ci.yml'), 'nightly_report')
        # A failed full_validation is a failure, not a cancellation, so the
        # tracker still runs; only a cancelled run skips the report.
        for text in ('if: ${{ !cancelled()', 'needs: full_validation', 'trackNightly', 'requireValidatedCommit'):
            self.assertIn(text, report)

    def test_pr_and_queue_consume_affected_plan(self):
        fixture = fixtures.WorkflowDispatchTests()
        for event in ('pull_request', 'merge_group'):
            self.assertIn('--ci-merge-plan', fixture.dispatch('test_suite', event))

    def test_retry_uses_the_original_steps_and_the_gate_waits_for_both_waves(self):
        full = workflow('full-validation.yml')
        needs = []
        for partition in (1, 2):
            p = f'_p{partition}'
            plan = job(full, f'macos_retry_plan{p}')
            self.assertIn(f'needs: [test_macos_partition{p}, test, test_containment, cargo_deny, isolation_guard]', plan)
            self.assertIn('actions: read', plan)
            self.assertIn('checks: read', plan)
            self.assertIn(f'PARTITIONS: "[{partition}]"', plan)
            retried = job(full, f'test_macos_partition_retry{p}')
            self.assertIn(f'needs: macos_retry_plan{p}', retried)
            self.assertIn(f"needs.macos_retry_plan{p}.outputs.retry_partitions != '[]'", retried)
            self.assertIn('steps: *macos_partition_steps', retried)
            needs += [f'test_macos_partition{p}', f'macos_retry_plan{p}', f'test_macos_partition_retry{p}']
            # Merge groups get two more waves after a backoff; each reuses the original steps.
            for wave, previous in ((2, ''), (3, '2')):
                before = f'macos_retry_plan{previous}{p}'
                later = job(full, f'macos_retry_plan{wave}{p}')
                self.assertIn("github.event_name == 'merge_group'", later)
                self.assertIn(f'needs.{before}.result == \'success\'', later)
                self.assertIn(f'RETRIES_USED: "{wave - 1}"', later)
                self.assertIn(f'needs.{before}.outputs.retry_partitions', later)
                again = job(full, f'test_macos_partition_retry{wave}{p}')
                self.assertIn('steps: *macos_partition_steps', again)
                self.assertIn(f'test_macos_partition_retry{wave} (${{{{ matrix.partition }}}}/2)', again)
                needs += [f'macos_retry_plan{wave}{p}', f'test_macos_partition_retry{wave}{p}']
        first = job(full, 'macos_retry_plan_p1')
        self.assertIn('ref: ${{ github.sha }}', first)
        self.assertIn('reportMacosCapacity', first)
        self.assertIn("allowRetry: process.env.NON_MACOS_PASSED === 'true'", first)
        self.assertIn('steps: *macos_retry_plan_steps', job(full, 'macos_retry_plan_p2'))
        self.assertIn('sleep 120', job(full, 'macos_retry_plan2_p1'))
        for name in ('macos_retry_plan3_p1', 'macos_retry_plan2_p2', 'macos_retry_plan3_p2'):
            self.assertIn('steps: *macos_later_plan_steps', job(full, name))
        self.assertIn('steps: &macos_partition_steps', job(full, 'test_macos_partition_p1'))
        self.assertIn('steps: *macos_partition_steps', job(full, 'test_macos_partition_p2'))
        check = job(full, 'macos_check')
        self.assertIn(f"needs: [{', '.join(needs)}]", check)
        self.assertIn('requireMacosValidation', check)
        self.assertNotIn('validated_commit:', full)
        for filename in ('ci.yml', 'release.yml'):
            self.assertIn('actions: read', job(workflow(filename), 'full_validation'))

    def test_macos_jobs_use_both_pools_and_each_retry_wave_swaps_them(self):
        full = workflow('full-validation.yml')
        # Waves 0 and 2: partition 2 on the selected runner, everything else hosted.
        # Waves 1 and 3: the opposite pool. Unset, every expression resolves to macos-15.
        for wave, on_seat in (('', True), ('_retry', False), ('_retry2', True), ('_retry3', False)):
            for partition in (1, 2):
                body = job(full, f'test_macos_partition{wave}_p{partition}')
                self.assertEqual(re.search(r'(?m)^    (runs-on: .*)$', body).group(1), partition_runner(on_seat))
                self.assertIn("timeout-minutes: ${{ github.event_name == 'merge_group' && "
                              "matrix.partition == 1 && 90 || 60 }}", body)

    def test_macos_jobs_are_unreachable_from_pull_requests(self):
        full = workflow('full-validation.yml')
        events = ("(github.event_name == 'merge_group' || github.event_name == 'schedule' || "
                  "github.event_name == 'workflow_dispatch' || "
                  "(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')))")
        for name in ('test_macos_partition', 'test_macos_partition_retry'):
            for partition in (1, 2):
                self.assertRegex(job(full, f'{name}_p{partition}'), r'(?m)^    if: .*' + re.escape(events))
        self.assertNotIn('pull_request', full.split('\njobs:\n', 1)[0])
        # A self-hosted host must not publish the cache that hosted runners restore.
        self.assertIn("runner.environment == 'github-hosted'", job(full, 'test_macos_partition_p1'))
        for name in ('macos_retry_plan_p1', 'macos_check'):
            self.assertIn('MACOS_RUNNER: ${{ vars.NILS_MACOS_RUNNER }}', job(full, name))
            self.assertIn('runner: process.env.MACOS_RUNNER', job(full, name))

    def test_release_build_depends_on_full_validation_of_authorized_sha(self):
        release = workflow('release.yml')
        verify = job(release, 'verify_ci')
        full = job(release, 'full_validation')
        self.assertIn('validate-release-invocation.sh', verify)
        self.assertNotIn('runReleaseGate', verify)
        self.assertIn('needs: verify_ci', full)
        self.assertIn('uses: ./.github/workflows/full-validation.yml', full)
        self.assertIn('commit: ${{ github.sha }}', full)
        self.assertIn('ref: ${{ github.sha }}', job(release, 'build'))
        self.assertIn('reused: ${{ steps.reuse.outputs.reused }}', verify)
        self.assertIn('actions: read', verify)
        self.assertIn('findReusableValidation', verify)
        self.assertIn("if: needs.verify_ci.outputs.reused != 'true'", full)
        gate = job(release, 'validation_gate')
        self.assertIn('needs: [verify_ci, full_validation]', gate)
        self.assertIn('if: always()', gate)
        self.assertIn('requireReleaseValidation', gate)
        # Reading the final gate job of this run needs `actions: read`, nothing more.
        self.assertRegex(gate, r'\n    permissions:\n      actions: read\n      contents: read\n    steps:\n')
        self.assertIn('attempt: Number(process.env.GITHUB_RUN_ATTEMPT)', gate)
        self.assertIn('needs: validation_gate', job(release, 'build'))
        publish = job(release, 'release')
        self.assertIn('needs: [build, macos_gate]', publish)
        self.assertIn("!cancelled() && needs.build.result == 'success' && needs.macos_gate.result == 'success'", publish)
        self.assertIn('needs: release', job(release, 'dispatch_homebrew_tap'))

    def test_release_retries_only_the_hosted_build_before_publication(self):
        release = workflow('release.yml')
        linux = job(release, 'build')
        self.assertEqual(linux.count('target: '), 2)
        self.assertNotIn('macos-15', linux)
        self.assertIn('steps: &release_build_steps', linux)
        self.assertNotIn('date +%s', linux)
        self.assertIn('50 * 60', job(release, 'validation_gate'))
        self.assertIn('needs.validation_gate.outputs.deadline', job(release, 'macos_wait'))
        for index, suffix in enumerate(('', '_retry', '_retry2'), 1):
            mac = job(release, 'build_macos' + suffix)
            self.assertIn('steps: *release_build_steps', mac)
            self.assertIn('runs-on: ${{ matrix.runs_on }}', mac)
            self.assertIn("!cancelled() && needs.validation_gate.result == 'success'", mac)
            self.assertIn('permissions:\n      contents: read\n    strategy:', mac)
            if index == 1:
                self.assertIn('needs: validation_gate', mac)
                self.assertIn('matrix: &macos_matrix', mac)
                self.assertIn('runs_on: macos-15', mac)
                self.assertIn('target: aarch64-apple-darwin', mac)
            else:
                previous = 'macos_report' + (str(index - 1) if index > 2 else '')
                self.assertIn(f'needs: [validation_gate, {previous}]', mac)
                self.assertIn(f"needs.{previous}.result == 'success' && needs.{previous}.outputs.decision == 'retry'", mac)
                self.assertIn('matrix: *macos_matrix', mac)
            report = job(release, 'macos_report' + (str(index) if index > 1 else ''))
            self.assertIn(f'needs: [validation_gate, build_macos{suffix}]', report)
            self.assertIn(f'RESULT: ${{{{ needs.build_macos{suffix}.result }}}}', report)
            self.assertIn(f'NUMBER: "{index}"', report)
            self.assertIn('needs.validation_gate.outputs.deadline', report)
            self.assertIn('!cancelled()', report)
            self.assertIn('permissions: ' + ('&macos_report_permissions' if index == 1 else '*macos_report_permissions'), report)
        self.assertIn('actions: read\n      checks: read\n      contents: read', job(release, 'macos_report'))
        wait = job(release, 'macos_wait')
        self.assertIn('needs: validation_gate', wait)
        self.assertIn('actions: read\n      contents: read', wait)
        self.assertNotIn('checks:', wait)
        gate = job(release, 'macos_gate')
        self.assertIn('needs: [macos_wait, macos_report, macos_report2, macos_report3]', gate)
        self.assertIn("!cancelled() && needs.macos_wait.result == 'success'", gate)
        self.assertEqual(release.count('uses: softprops/action-gh-release@'), 1)
        self.assertNotRegex(release, r'actions: write|rerunWorkflow|reRunJob|createWorkflowDispatch')
        for downstream in ('publish_crates', 'fold_release_devlog', 'dispatch_homebrew_tap'):
            self.assertIn('needs: release', job(release, downstream))
            self.assertIn("!cancelled() && needs.release.result == 'success'", job(release, downstream))

    def test_shared_full_gate_checks_out_exact_sha_and_has_no_scope_shortcuts(self):
        full = workflow('full-validation.yml')
        self.assertIn('workflow_call:', full)
        self.assertNotIn('ref: ${{ inputs.commit }}', full)
        self.assertNotIn('--ci-merge-plan', full)
        self.assertNotIn('--docs-only', full)
        self.assertNotIn('release_only', full)
        self.assertNotIn('PR_DEFER_FULL', full)
        for name in ('test', 'test_containment', 'test_macos_partition_p1', 'test_macos', 'cargo_deny', 'coverage', 'gate'):
            body = job(full, name)
            self.assertIn('ref: ${{ github.sha }}', body)
            self.assertIn('persist-credentials: false', body)
            self.assertIn('timeout-minutes:', body)
        partition = job(full, 'test_macos_partition_p1')
        self.assertIn(partition_runner(True), partition)
        self.assertIn('partition: [1]', partition)
        self.assertIn('partition: [2]', job(full, 'test_macos_partition_p2'))
        self.assertIn('NILS_CLI_NEXTEST_PARTITION: count:${{ matrix.partition }}/2', partition)
        # Only ordinary merge groups run plain nextest; every other event stays
        # instrumented, so the 85% floor in test_macos keeps its coverage data.
        plain = "inputs.macos_partitions_only && 'nextest' || 'llvm-cov'"
        self.assertIn('NILS_CLI_TEST_RUNNER: ${{ ' + plain + ' }}', partition)
        self.assertNotIn('NILS_CLI_TEST_RUNNER: llvm-cov', partition)
        self.assertNotIn('SKIP_PARTITION_REPORT', partition)
        # The cache namespace this step selects is asserted by
        # test_macos_cache_variants_use_distinct_shared_keys.
        self.assertIn("name: Nextest partition (${{ inputs.macos_partitions_only && 'plain' || 'instrumented' }})", partition)
        self.assertIn('Cleanup coverage outputs (avoid bloating cache)', partition)
        self.assertNotIn('fail-under', partition)
        merge = job(full, 'test_macos')
        self.assertIn('needs: macos_check', merge)
        self.assertIn('NILS_CLI_COVERAGE_FAIL_UNDER_LINES: "85"', merge)
        self.assertIn('scripts/ci/merge-lcov.py', merge)
        self.assertIn('Full validation marker', merge)
        self.assertIn('test -s target/coverage/lcov.info', job(full, 'coverage'))
        gate = job(full, 'gate')
        # The gate decides on any need failure or job cancellation; only a
        # cancelled run skips it, where the required test check fails instead.
        self.assertIn('if: ${{ !cancelled() }}', gate)
        self.assertIn('needs: [test, macos_check, test_macos, coverage, test_containment, '
                      'cargo_deny, isolation_guard]', gate)
        self.assertIn('requireFullValidation', gate)
        self.assertIn('toJSON(needs)', gate)
        self.assertIn('git rev-parse HEAD', gate)
        self.assertIn('EXPECTED_COMMIT: ${{ inputs.commit }}', gate)

    def test_full_checks_have_fragment_validator_prerequisites(self):
        full = workflow('full-validation.yml')
        self.assertIn('DEVLOG_LAYOUT: fragments', full)
        body = job(full, 'test')
        self.assertIn('cargo build --locked -p nils-devlog', body)
        self.assertLess(body.index('Build devlog validator'), body.index('Nils CLI checks'))

    def test_validator_setup_exposes_only_devlog_to_later_steps(self):
        setups = (('ci.yml', 'test_suite', 'Build repository devlog checker'),
                  ('full-validation.yml', 'test', 'Build devlog validator'))
        for filename, name, step_name in setups:
            with self.subTest(workflow=filename, job=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                binaries = root / 'target/debug'
                binaries.mkdir(parents=True)
                for binary in ('devlog', 'semantic-commit', 'agent-hook'):
                    (binaries / binary).write_text(binary + '\n')
                tools = root / 'tools'
                tools.mkdir()
                cargo = tools / 'cargo'
                cargo.write_text('#!/bin/sh\nexit 0\n')
                cargo.chmod(0o755)
                runner_temp = root / 'runner-temp'
                runner_temp.mkdir()
                github_path = root / 'github-path'
                body = job(workflow(filename), name)
                step = body.split(f'      - name: {step_name}\n', 1)[1].split('\n      - name:', 1)[0]
                script = step.split('        run: |\n', 1)[1]
                script = '\n'.join(line[10:] for line in script.splitlines() if line.startswith('          '))
                env = dict(os.environ, RUNNER_TEMP=str(runner_temp), GITHUB_PATH=str(github_path),
                           GITHUB_WORKSPACE=str(root), PATH=str(tools) + os.pathsep + os.environ['PATH'])
                result = subprocess.run(['bash', '-euo', 'pipefail', '-c', script], cwd=root,
                                        env=env, text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                additions = github_path.read_text().splitlines()
                self.assertEqual(len(additions), 1)
                exposed = Path(additions[0])
                self.assertEqual(sorted(path.name for path in exposed.iterdir()), ['devlog'])
                self.assertEqual(exposed.parent, runner_temp)
                self.assertEqual((exposed / 'devlog').read_text(), 'devlog\n')

    def test_required_linux_checks_fail_closed(self):
        ci = workflow('ci.yml')
        for name in ('test', 'test_suite', 'cargo_deny', 'test_containment'):
            condition = next(line.removeprefix('    if: ') for line in job(ci, name).splitlines()
                             if line.startswith('    if: '))
            for event in ('pull_request', 'merge_group', 'push', 'schedule', 'workflow_dispatch'):
                with self.subTest(job=name, event=event):
                    # Strip the ${{ }} wrapper and model a run that was not
                    # cancelled; the event predicates alone decide here.
                    expression = condition.strip()
                    if expression.startswith('${{ ') and expression.endswith(' }}'):
                        expression = expression[4:-3]
                    expression = (expression.replace('github.event_name', repr(event))
                                  .replace('!cancelled()', 'True').replace('always()', 'True'))
                    observed = eval(expression.replace('&&', 'and').replace('||', 'or'),
                                    {'__builtins__': {}}, {})
                    self.assertEqual(observed, event in ('pull_request', 'merge_group'))

    def test_failed_change_detection_cannot_be_accepted_as_a_skipped_test(self):
        body = job(workflow('ci.yml'), 'test_suite')
        step = body.split('      - name: Require change detection\n', 1)[1]
        script = step.split('        run: |\n', 1)[1].split('\n      - name:', 1)[0]
        script = '\n'.join(line[10:] for line in script.splitlines() if line.startswith('          '))
        for state in ('success', 'failure', 'cancelled', 'skipped', ''):
            result = subprocess.run(['bash', '-euo', 'pipefail', '-c', script],
                env=dict(os.environ, CHANGES_RESULT=state), capture_output=True)
            self.assertEqual(result.returncode == 0, state == 'success')

    def test_required_test_check_is_an_always_aggregator_over_the_suite(self):
        # A required check skipped by its `if` reports as Success and does
        # not block merging, so the required `test` check must never be a
        # skip: it is a short always() aggregator that fails closed on any
        # need result other than success. The suite itself runs in
        # `test_suite`, which a cancellation stops instead of starting and
        # which is skipped when `changes` fails.
        ci = workflow('ci.yml')
        aggregator = job(ci, 'test')
        condition = next(line.removeprefix('    if: ') for line in aggregator.splitlines()
                         if line.startswith('    if: '))
        self.assertIn('always()', condition)
        self.assertNotIn('!cancelled()', condition)
        self.assertIn("github.event_name != 'push'", condition)
        self.assertIn("(github.event_name == 'pull_request' || "
                      "github.event_name == 'merge_group')", condition)
        self.assertIn('    needs: [changes, test_suite]', aggregator)
        timeout = next(line.removeprefix('    timeout-minutes: ')
                       for line in aggregator.splitlines()
                       if line.startswith('    timeout-minutes: '))
        self.assertLessEqual(int(timeout), 10)
        self.assertNotIn('actions/checkout', aggregator)
        self.assertIn('      - name: Require change detection and test suite', aggregator)

        worker = job(ci, 'test_suite')
        worker_condition = next(line.removeprefix('    if: ') for line in worker.splitlines()
                                if line.startswith('    if: '))
        self.assertEqual(
            worker_condition.strip(),
            "github.event_name != 'push' && "
            "(github.event_name == 'pull_request' || github.event_name == 'merge_group')")
        self.assertNotIn('always()', worker_condition)
        self.assertNotIn('!cancelled()', worker_condition)
        self.assertIn('    needs: changes', worker)
        self.assertIn('      - name: Configure gate reports', worker)
        self.assertIn('      - name: Nils CLI checks', worker)
        self.assertIn('      - name: Require exact-commit queue validation', worker)

    def test_test_aggregator_fails_unless_both_needs_succeed(self):
        body = job(workflow('ci.yml'), 'test')
        step = body.split('      - name: Require change detection and test suite\n', 1)[1]
        script = step.split('        run: |\n', 1)[1].split('\n      - name:', 1)[0]
        script = '\n'.join(line[10:] for line in script.splitlines() if line.startswith('          '))
        for changes in ('success', 'failure', 'cancelled', 'skipped', ''):
            for suite in ('success', 'failure', 'cancelled', 'skipped', ''):
                with self.subTest(changes=changes, test_suite=suite):
                    result = subprocess.run(['bash', '-euo', 'pipefail', '-c', script],
                        env=dict(os.environ, CHANGES_RESULT=changes, TEST_SUITE_RESULT=suite),
                        capture_output=True)
                    self.assertEqual(result.returncode == 0,
                                     changes == 'success' and suite == 'success')

    def test_optional_jobs_are_skipped_only_when_the_run_was_cancelled(self):
        ci = workflow('ci.yml')
        caller = job(ci, 'full_validation')
        condition = next(line.removeprefix('    if: ') for line in caller.splitlines()
                         if line.startswith('    if: '))
        # The called workflow is not a required check, so a cancelled run must
        # not start it; the merge-group failure path stays explicit.
        self.assertIn('!cancelled()', condition)
        self.assertNotIn('always()', condition)
        self.assertIn("needs.changes.result == 'success'", condition)
        report = job(ci, 'nightly_report')
        report_condition = next(line.removeprefix('    if: ') for line in report.splitlines()
                                if line.startswith('    if: '))
        self.assertIn('!cancelled()', report_condition)
        self.assertNotIn('always()', report_condition)
        # A failed full_validation is a failure, not a cancellation, so the
        # nightly tracker still reports it.
        self.assertIn('needs: full_validation', report)

    def test_shared_final_gates_are_skipped_only_when_the_run_was_cancelled(self):
        full = workflow('full-validation.yml')
        for name, decision in (('macos_check', 'requireMacosValidation'),
                               ('gate', 'requireFullValidation')):
            with self.subTest(job=name):
                body = job(full, name)
                condition = next(line.removeprefix('    if: ') for line in body.splitlines()
                                 if line.startswith('    if: '))
                # The whole condition is the cancellation check: no extra terms.
                self.assertEqual(condition.strip(), '${{ !cancelled() }}')
                self.assertIn(decision, body)

    def probe_script(self):
        body = job(workflow('agent-session-tempdir-probe.yml'), 'agent_session_tempdir_probe')
        step = body.split('      - name: Detect agent-session probe inputs\n', 1)[1]
        step = step.split('        run: |\n', 1)[1].split('\n      - name:', 1)[0]
        script = '\n'.join(line[10:] for line in step.splitlines() if line.startswith('          '))
        detector = 'scripts/ci/agent-session-probe-inputs.py'
        return script.replace(detector, f'"{ROOT / detector}"')

    def test_agent_session_probe_workspace_bump(self):
        script = self.probe_script()
        manifest = 'crates/agent-session/Cargo.toml'
        files = {
            'Cargo.toml': '[workspace]\nmembers = ["crates/agent-session", "crates/shared"]\n'
                          '[workspace.package]\nversion = "1.0.0"\n'
                          '[profile.dev]\ndebug = true\n',
            manifest: '[package]\nname = "session"\nversion = "1.0.0"\n'
                      '[dependencies]\nshared = { path = "../shared", version = "1.0.0" }\n'
                      'external = "2"\n',
            'crates/shared/Cargo.toml': '[package]\nname = "shared"\nversion = "1.0.0"\n',
            'crates/shared/src/lib.rs': '',
            'crates/shared/tests/check.rs': '',
            'crates/agent-session/src/lib.rs': '',
            'Cargo.lock': 'version = 4\n[[package]]\nname = "session"\nversion = "1.0.0"\n'
                          'dependencies = ["shared"]\n[[package]]\nname = "shared"\nversion = "1.0.0"\n'
                          '[[package]]\nname = "external"\nversion = "2.0.0"\nsource = "registry+https://example.org"\n',
            'THIRD_PARTY_LICENSES.md': '1.0.0',
            'THIRD_PARTY_NOTICES.md': '1.0.0',
        }
        bumped = {path: text.replace('1.0.0', '1.0.1') for path, text in files.items()}
        bumped[manifest] = bumped[manifest].replace('path =', 'path=')
        cases = {
            'versions only': {},
            'registry requirement': {manifest: bumped[manifest].replace('"2"', '"3"')},
            'registry lock': {'Cargo.lock': bumped['Cargo.lock'].replace('2.0.0', '2.0.1')},
            'lock dependency': {'Cargo.lock': bumped['Cargo.lock'].replace('["shared"]', '["external"]')},
            'feature': {manifest: bumped[manifest] + '[features]\nextra = []\n'},
            'profile': {'Cargo.toml': bumped['Cargo.toml'].replace('true', 'false')},
            'profile type': {'Cargo.toml': bumped['Cargo.toml'].replace('true', '1')},
            'invalid local version': {'Cargo.lock': bumped['Cargo.lock'].replace('1.0.1', 'invalid')},
            'dependency': {manifest: bumped[manifest] + 'extra = "3"\n'},
            'source': {'crates/agent-session/src/lib.rs': '// changed'},
            'test': {'crates/shared/tests/check.rs': '// new'},
            'bad manifest': {manifest: '['},
            'bad lock': {'Cargo.lock': '['},
        }
        with tempfile.TemporaryDirectory(prefix='probe-bump-') as directory:
            root = Path(directory)

            def git(*args):
                return subprocess.check_output(['git', *args], cwd=root, text=True).strip()

            def snapshot(contents):
                for path, text in contents.items():
                    target = root / path
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_text(text)
                git('add', '--', *contents)
                git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.org',
                    'commit', '-qm', 'fixture')
                return git('rev-parse', 'HEAD')

            git('init', '-q')
            base = snapshot(files)
            for name, extra in cases.items():
                with self.subTest(name=name):
                    head = snapshot({**bumped, **extra})
                    output, summary = root / 'output', root / 'summary'
                    output.write_text('')
                    summary.write_text('')
                    env = dict(os.environ, BASE_SHA=base, HEAD_SHA=head,
                               GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(summary))
                    result = subprocess.run(['bash', '-euo', 'pipefail', '-c', script],
                                            cwd=root, env=env, text=True, capture_output=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(output.read_text(), f'run_probe={str(bool(extra)).lower()}\n')
                    if not extra:
                        self.assertIn('version-only', summary.read_text())

    def test_agent_session_probe_runs_for_each_direct_shared_input(self):
        script = self.probe_script()
        cases = {
            'scripts/ci/agent-session-probe-inputs.py': True,
            'scripts/ci/tempdir-leak-report.py': True,
            'scripts/ci/tempdir-leak-wrapper.sh': True,
            'scripts/ci/gate-reports.py': True,
            '.config/nextest.toml': True,
            'docs/unrelated.md': False,
        }
        with tempfile.TemporaryDirectory(prefix='ci-probe-inputs-') as directory:
            root = Path(directory).resolve()
            cargo = root / 'cargo'
            cargo.write_text('#!/bin/sh\ncat "$CARGO_METADATA_FIXTURE"\n')
            cargo.chmod(0o755)
            git = root / 'git'
            git.write_text('#!/bin/sh\ncase "$1" in\n'
                           '  rev-parse) printf "%s\\n" "$HEAD_SHA" ;;\n'
                           '  diff) printf "%s\\0" "$CHANGED_PATH" ;;\n'
                           '  *) exit 1 ;;\nesac\n')
            git.chmod(0o755)
            metadata = root / 'metadata.json'
            metadata.write_text(json.dumps({
                'workspace_root': str(root),
                'packages': [{
                    'manifest_path': str(root / 'crates/agent-session/Cargo.toml'),
                    'dependencies': [],
                }],
            }))
            output = root / 'output'
            summary = root / 'summary'
            env = dict(os.environ, PATH=str(root) + os.pathsep + os.environ['PATH'],
                       BASE_SHA='a' * 40, HEAD_SHA='b' * 40, CARGO_METADATA_FIXTURE=str(metadata),
                       GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(summary))
            for path, expected in cases.items():
                with self.subTest(path=path):
                    output.write_text('')
                    summary.write_text('')
                    result = subprocess.run(['bash', '-euo', 'pipefail', '-c', script], cwd=root,
                                            env=dict(env, CHANGED_PATH=path), text=True, capture_output=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(output.read_text(), f'run_probe={str(expected).lower()}\n')
                    self.assertIn(json.dumps(path) if expected else 'No qualifying change.', summary.read_text())

    def test_required_queue_check_reads_the_exact_gate_job_from_the_current_attempt(self):
        body = job(workflow('ci.yml'), 'test_suite')
        step = body.split('      - name: Require exact-commit queue validation\n', 1)[1]
        step = step.split('\n      - name:', 1)[0]
        self.assertIn("if: github.event_name == 'merge_group'", step)
        self.assertIn('uses: actions/github-script@v9', step)
        self.assertIn('await waitForValidatedCommit({', step)
        self.assertIn('deadlineMs: Number(process.env.JOB_STARTED_MS) + 210 * 60 * 1000', step)
        self.assertIn('github, context, attempt: Number(process.env.GITHUB_RUN_ATTEMPT)', step)
        self.assertIn('actions: read', body)
        self.assertNotIn('needs.full_validation.outputs', step)

    def test_instrumented_workflow_selects_the_expected_profiles(self):
        caller = job(workflow('ci.yml'), 'full_validation')
        select = next(line.removeprefix('    if: ') for line in caller.splitlines()
                      if line.startswith('    if: '))
        profile = re.search(r'macos_partitions_only: \$\{\{ (.+) \}\}', caller).group(1)
        docs_profile = re.search(r'queue_docs_only: \$\{\{ (.+) \}\}', caller).group(1)
        cases = [
            ('merge_group', 'success', 'true', 'false', 'full'),
            ('merge_group', 'success', 'false', 'false', 'macos'),
            ('merge_group', 'success', 'false', '', 'macos'),
            ('merge_group', 'success', 'false', 'true', 'prose'),
            ('merge_group', 'failure', 'false', 'false', None),
            ('merge_group', 'cancelled', 'true', 'false', None),
            ('pull_request', 'success', 'false', 'false', None),
            ('pull_request', 'success', 'true', 'false', None),
            ('push', 'skipped', '', '', None),
            ('schedule', 'skipped', '', '', 'full'),
            ('workflow_dispatch', 'skipped', '', '', 'full'),
        ]
        for event, detection, candidate, docs_only, expected in cases:
            with self.subTest(event=event, detection=detection, candidate=candidate, docs_only=docs_only):
                context = {'github.event_name': event, 'github.ref': 'refs/heads/main',
                           'needs.changes.result': detection,
                           'needs.changes.outputs.release_candidate': candidate,
                           'needs.changes.outputs.queue_docs_only': docs_only}

                def evaluate(expression):
                    for key, value in context.items():
                        expression = expression.replace(key, repr(value))
                    expression = expression.strip()
                    if expression.startswith('${{') and expression.endswith('}}'):
                        expression = expression[3:-2].strip()
                    # Every case models a run that was not cancelled.
                    return eval(expression.replace('!cancelled()', 'True').replace('always()', 'True')
                                .replace('&&', 'and').replace('||', 'or'),
                                {'__builtins__': {}}, {})

                observed = None
                if evaluate(select):
                    observed = ('prose' if evaluate(docs_profile) else 'macos') if evaluate(profile) else 'full'
                self.assertEqual(observed, expected)

        shared = workflow('full-validation.yml')
        for name in ('test', 'test_containment', 'cargo_deny', 'test_macos', 'coverage'):
            self.assertIn('!inputs.macos_partitions_only', job(shared, name))
        partitions = job(shared, 'test_macos_partition_p1')
        self.assertIn('if: ${{ !inputs.queue_docs_only && ', partitions)
        gate = job(shared, 'gate')
        self.assertIn('MACOS_PARTITIONS_ONLY: ${{ inputs.macos_partitions_only }}', gate)
        self.assertIn('macosPartitionsOnly: process.env.MACOS_PARTITIONS_ONLY === "true"', gate)

    def test_nightly_report_serializes_tracker_updates_with_least_permissions(self):
        ci = workflow('ci.yml')
        report = job(ci, 'nightly_report')
        self.assertIn('!cancelled()', report)
        self.assertNotIn('always()', report)
        self.assertIn('needs: full_validation', report)
        permissions = re.search(r'^    permissions:\n((?:      [^\n]+\n)+)', report, re.M).group(1)
        self.assertEqual(dict(line.strip().split(': ', 1) for line in permissions.splitlines()),
                         {'contents': 'read', 'actions': 'read', 'issues': 'write'})
        self.assertIn('persist-credentials: false', report)
        self.assertIn('trackNightly', report)
        self.assertIn('await requireValidatedCommit({', report)
        self.assertIn("'nightly-main'", ci)
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", ci)
        self.assertIn('node scripts/ci/tests/nightly-tracker.test.cjs', (ROOT / 'scripts/ci/nils-cli-verification.sh').read_text())

    def test_nightly_consumers_wait_for_full_validation_and_gate_badge_writes(self):
        ci = workflow('ci.yml')
        self.assertNotIn('needs.full_validation.outputs', ci)
        badge = job(ci, 'coverage_badge')
        for consumer in (badge, job(ci, 'nightly_report')):
            self.assertIn('needs: full_validation', consumer)
            self.assertIn('actions: read', consumer)
            self.assertIn("github.event_name == 'schedule'", consumer)
            self.assertIn("github.event_name == 'workflow_dispatch'", consumer)
            self.assertIn("github.ref == 'refs/heads/main'", consumer)
        self.assertIn('result-encoding: string', badge)
        for action in ('Download coverage LCOV', 'Generate coverage badge', 'Publish coverage badge branch'):
            self.assertIn(f'- name: {action}\n        if: steps.validation.outputs.result == github.sha', badge)


if __name__ == '__main__':
    unittest.main(verbosity=2)
