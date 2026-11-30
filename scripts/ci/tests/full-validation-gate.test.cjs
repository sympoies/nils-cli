'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const gate = require('../../../.github/scripts/full-validation-gate.cjs');
const { requireFullValidation, requireValidatedCommit, waitForValidatedCommit } = gate;
const retryRun = require('./fixtures/queue-validation-retry-run.json');
const nightlyRetryRun = require('./fixtures/nightly-validation-retry-run.json');
const sha = 'a'.repeat(40);
const names = ['test', 'test_macos', 'coverage', 'test_containment', 'cargo_deny', 'macos_check'];
function fixture() {
  return Object.fromEntries(names.map(name => [name, { result: 'success' }]));
}
test('full exact-commit validation admits publication', () => {
  assert.equal(requireFullValidation({ expected: sha, actual: sha, needs: fixture() }), true);
});
for (const name of names) {
  for (const result of ['failure', 'cancelled', 'skipped', undefined]) {
    test(`${name}/${result} blocks asset publication and tap dispatch`, () => {
      const needs = fixture();
      needs[name] = { result };
      const writes = [];
      assert.throws(() => {
        requireFullValidation({ expected: sha, actual: sha, needs });
        writes.push('assets', 'tap');
      }, /full validation/i);
      assert.deepEqual(writes, []);
    });
  }
}
test('the isolation guard is required only when requested', () => {
  const needs = { ...fixture(), isolation_guard: { result: 'skipped' } };
  assert.equal(requireFullValidation({ expected: sha, actual: sha, needs }), true);
  assert.throws(() => requireFullValidation({ expected: sha, actual: sha, needs, isolationGuard: true }), /isolation_guard/);
  needs.isolation_guard.result = 'success';
  assert.equal(requireFullValidation({ expected: sha, actual: sha, needs, isolationGuard: true }), true);
});
test('a different or missing commit fails closed', () => {
  for (const actual of ['b'.repeat(40), '', undefined]) {
    assert.throws(() => requireFullValidation({ expected: sha, actual, needs: fixture() }), /commit/i);
  }
});

test('ordinary queue requires the strict macOS result without full Linux or coverage lanes', () => {
  const queue = { expected: sha, actual: sha, macosPartitionsOnly: true };
  assert.equal(requireFullValidation({
    ...queue, needs: { macos_check: { result: 'success' } },
  }), true);
  for (const result of ['failure', 'cancelled', 'skipped', undefined]) {
    const needs = { ...fixture(), macos_check: { result } };
    assert.throws(() => requireFullValidation({ ...queue, needs }), /macos_check/);
  }
  assert.throws(() => requireFullValidation({
    ...queue, actual: 'b'.repeat(40), needs: { macos_check: { result: 'success' } },
  }), /commit/i);
});

test('partitions alone cannot satisfy full validation', () => {
  assert.throws(() => requireFullValidation({
    expected: sha, actual: sha, needs: { test_macos_partition: { result: 'success' } },
  }), /test_macos, coverage/);
});

// Replay Actions run 45411646819, whose caller received an empty reusable output.
const retryJobs = retryRun.jobs.map(job => ({
  ...job, run_id: retryRun.runId, run_attempt: retryRun.attempt, head_sha: retryRun.sha,
}));
const retryGate = retryJobs.find(job => job.name === 'full_validation / gate');
const otherJobs = retryJobs.filter(job => job !== retryGate);

function replayQueueGate(jobs) {
  return requireValidatedCommit(replayContext(retryRun, jobs, 'merge_group'));
}

function replayContext(run, jobs, eventName) {
  const { runId, sha, attempt } = run;
  const context = { repo: { owner: 'owner', repo: 'repo' }, runId, sha, eventName };
  const listJobsForWorkflowRunAttempt = Symbol('listJobsForWorkflowRunAttempt');
  const github = {
    rest: { actions: { listJobsForWorkflowRunAttempt } },
    async paginate(method, query) {
      assert.equal(method, listJobsForWorkflowRunAttempt);
      assert.deepEqual(query, {
        ...context.repo, run_id: runId, attempt_number: attempt, per_page: 100,
      });
      return jobs;
    },
  };
  return { github, context, attempt };
}

test('the recorded successful retry validates the exact merge-group commit', async () => {
  assert.equal(await replayQueueGate(retryJobs), retryRun.sha);
});

for (const [description, gates] of [
  ['missing final gate', []],
  ['ambiguous final gates', [retryGate, retryGate]],
  ['failed final gate', [{ ...retryGate, conclusion: 'failure' }]],
  ['cancelled final gate', [{ ...retryGate, conclusion: 'cancelled' }]],
  ['unfinished final gate', [{ ...retryGate, status: 'in_progress', conclusion: null }]],
  ['wrong run', [{ ...retryGate, run_id: retryRun.runId + 1 }]],
  ['wrong attempt', [{ ...retryGate, run_attempt: retryRun.attempt + 1 }]],
  ['wrong commit', [{ ...retryGate, head_sha: 'b'.repeat(40) }]],
]) {
  test(`queue validation rejects ${description}`, async () => {
    await assert.rejects(replayQueueGate([...otherJobs, ...gates]), /full validation/i);
  });
}

// A merge group runs Linux validation beside full validation, so the final gate may still be running.
function waitFixture(snapshots) {
  const { github, context, attempt } = replayContext(retryRun, retryJobs, 'merge_group');
  const polls = [];
  let clock = 0;
  const jobs = [...snapshots];
  github.paginate = async () => {
    polls.push(clock);
    return jobs.length > 1 ? jobs.shift() : jobs[0];
  };
  const sleep = async ms => { clock += ms; };
  return { github, context, attempt, polls, sleep, now: () => clock };
}
const running = [...otherJobs, { ...retryGate, status: 'in_progress', conclusion: null }];

test('the wait returns once a running final gate succeeds, polling at the interval', async () => {
  const fixture = waitFixture([running, running, retryJobs]);
  const commit = await waitForValidatedCommit({ ...fixture, intervalMs: 1000, deadlineMs: 10000 });
  assert.equal(commit, retryRun.sha);
  assert.deepEqual(fixture.polls, [0, 1000, 2000]);
});

test('the wait retries a transient API error but fails on persistent ones', async () => {
  const flaky = waitFixture([retryJobs]);
  const real = flaky.github.paginate;
  let calls = 0;
  flaky.github.paginate = async (...args) => { if (calls++ === 0) throw new Error('503'); return real(...args); };
  assert.equal(await waitForValidatedCommit({ ...flaky, intervalMs: 1000, deadlineMs: 10000 }), retryRun.sha);
  const down = waitFixture([retryJobs]);
  down.github.paginate = async () => { throw new Error('503'); };
  await assert.rejects(waitForValidatedCommit({ ...down, intervalMs: 1000, deadlineMs: 10000 }), /503/);
});

test('the deadline is absolute, so earlier work does not shorten the wait', async () => {
  const fixture = waitFixture([running, running, retryJobs]);
  const started = fixture.now();
  const commit = await waitForValidatedCommit({ ...fixture, intervalMs: 1000, deadlineMs: started + 5000 });
  assert.equal(commit, retryRun.sha);
});

test('the last poll lands on the deadline even when it is not a multiple of the interval', async () => {
  const fixture = waitFixture([running, running, retryJobs]);
  assert.equal(await waitForValidatedCommit({ ...fixture, intervalMs: 1000, deadlineMs: 1500 }), retryRun.sha);
  assert.deepEqual(fixture.polls, [0, 1000, 1500]);
});

for (const minutes of [72, 100]) {
  test(`a gate completing ${minutes} minutes after the job start passes within the 120 minute deadline`, async () => {
    const fixture = waitFixture([running]);
    const gateDone = minutes * 60000;
    const real = fixture.github.paginate;
    fixture.github.paginate = async (...args) => {
      await real(...args);
      return fixture.now() >= gateDone ? retryJobs : running;
    };
    const commit = await waitForValidatedCommit({ ...fixture, intervalMs: 60000, deadlineMs: 120 * 60000 });
    assert.equal(commit, retryRun.sha);
    assert.equal(fixture.now(), gateDone);
  });
}

test('a gate still running at the 120 minute deadline fails closed', async () => {
  const fixture = waitFixture([running]);
  await assert.rejects(
    waitForValidatedCommit({ ...fixture, intervalMs: 60000, deadlineMs: 120 * 60000 }),
    /wait budget \(final gate: in_progress\)/,
  );
  assert.equal(fixture.now(), 120 * 60000);
});

test('the wait fails when the final gate completes unsuccessfully', async () => {
  const failed = [...otherJobs, { ...retryGate, conclusion: 'failure' }];
  const fixture = waitFixture([running, failed]);
  await assert.rejects(
    waitForValidatedCommit({ ...fixture, intervalMs: 1000, deadlineMs: 10000 }),
    /final gate: completed\/failure/,
  );
  assert.deepEqual(fixture.polls, [0, 1000]);
});

for (const [description, snapshot] of [['running', running], ['absent', otherJobs]]) {
  test(`the wait ends at its budget and rejects a ${description} final gate`, async () => {
    const fixture = waitFixture([snapshot]);
    await assert.rejects(
      waitForValidatedCommit({ ...fixture, intervalMs: 1000, deadlineMs: 3000 }),
      new RegExp(`wait budget \\(final gate: ${description === 'running' ? 'in_progress' : 'absent'}\\)`),
    );
    assert.deepEqual(fixture.polls, [0, 1000, 2000, 3000]);
  });
}

test('the wait still checks run, attempt and commit of a finished gate', async () => {
  const wrong = [...otherJobs, { ...retryGate, head_sha: 'b'.repeat(40) }];
  const fixture = waitFixture([wrong]);
  await assert.rejects(waitForValidatedCommit({ ...fixture, intervalMs: 1000, deadlineMs: 3000 }), /full validation/i);
  assert.deepEqual(fixture.polls, [0]);
});

const ci = readFileSync(path.join(__dirname, '../../../.github/workflows/ci.yml'), 'utf8');
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;

function workflowScript(job, step) {
  const body = ci.split(`\n  ${job}:\n`)[1].split(/\n  [a-z_]+:\n/)[0];
  const script = body.split(`      - name: ${step}\n`)[1]?.match(/          script: \|\n((?: {12}[^\n]*\n)+)/)?.[1];
  assert.ok(script, `missing script for ${job} / ${step}`);
  return new AsyncFunction('github', 'context', 'core', 'process', 'require', script);
}

for (const event of ['schedule', 'workflow_dispatch']) {
  for (const conclusion of ['success', 'failure']) {
    const jobs = nightlyRetryRun.jobs.map(job => ({
      ...job,
      run_id: nightlyRetryRun.runId,
      run_attempt: nightlyRetryRun.attempt,
      head_sha: nightlyRetryRun.sha,
      conclusion: job.name === 'full_validation / gate' ? conclusion : job.conclusion,
    }));
    const { github, context, attempt } = replayContext(nightlyRetryRun, jobs, event);
    const process = { env: { GITHUB_RUN_ATTEMPT: String(attempt) } };
    test(`${event} reports ${conclusion} after the macOS retry`, async () => {
      const update = workflowScript('nightly_report', 'Update nightly tracking issue');
      const results = [];
      const modules = {
        './.github/scripts/nightly-tracker.cjs': { trackNightly: async ({ result }) => results.push(result) },
        './.github/scripts/full-validation-gate.cjs': gate,
        'node:fs': { existsSync: () => false },
      };
      await update(github, context, { warning() {} }, process, name => modules[name]);
      assert.deepEqual(results, [conclusion]);
    });
    test(`${event} badge proof for a ${conclusion} final gate`, async () => {
      const verify = workflowScript('coverage_badge', 'Require exact-commit validation');
      const run = verify(github, context, {}, process, () => gate);
      if (conclusion === 'success') {
        assert.equal(await run, nightlyRetryRun.sha);
      } else {
        await assert.rejects(run, /validation/i);
      }
    });
  }
}
