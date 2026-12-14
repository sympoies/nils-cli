'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { capacityReason, setupErrorReason, reportMacosCapacity, requireMacosValidation } = require('../../../.github/scripts/macos-runner-capacity.cjs');

const message = 'The job was not acquired by Runner of type hosted even after multiple attempts';
const sha = 'a'.repeat(40);
function unacquired() {
  return {
    name: 'full_validation / test_macos_partition (2/2)',
    conclusion: 'cancelled', steps: [], runner_id: 0, runner_name: '',
    labels: ['macos-15'], status: 'completed', head_sha: sha,
    check_run_url: 'https://api.github.com/repos/example/project/check-runs/1',
    annotations: [{ annotation_level: 'failure', message }],
  };
}

test('only the complete hosted acquisition signature is capacity', () => {
  for (const change of [
    { conclusion: 'failure' }, { conclusion: 'timed_out' }, { conclusion: 'success' },
    { steps: [{ name: 'Set up job' }] }, { steps: undefined },
    { runner_id: 12 }, { runner_id: undefined }, { runner_name: 'assigned-runner' },
    { annotations: [] }, { annotations: [{ annotation_level: 'notice', message }] },
    { annotations: [{ annotation_level: 'failure', message: 'The operation was canceled.' }] },
    { labels: ['ubuntu-latest'] }, { name: 'test' },
  ]) {
    assert.equal(capacityReason([{ ...unacquired(), ...change }]), '', JSON.stringify(change));
  }
  assert.match(capacityReason([{ ...unacquired(), name: 'macos_clippy', labels: ['macos-15'] }]),
    /hosted runner capacity \(not acquired\): macos_clippy/);
});

function apiFixture(jobs = [unacquired()], annotations) {
  const calls = [];
  const errors = [];
  const outputs = {};
  const github = {
    rest: { actions: { listJobsForWorkflowRunAttempt: 'jobs' }, checks: { listAnnotations: 'annotations' } },
    paginate: async (route, args) => {
      calls.push({ route, args });
      if (route === 'jobs') return jobs;
      return annotations ?? unacquired().annotations;
    },
  };
  const fixture = { github, context: { repo: { owner: 'example', repo: 'project' }, runId: 123, sha },
    core: { error: reason => errors.push(reason), setOutput: (key, value) => { outputs[key] = value; } },
    calls, errors, outputs, summary: '' };
  fixture.core.summary = {
    addRaw: text => { fixture.summary += text; return fixture.core.summary; },
    write: async () => {},
  };
  return fixture;
}

test('reporter reads the current attempt and annotates capacity without setting success', async () => {
  const fixture = apiFixture();
  const oldAttempt = process.env.GITHUB_RUN_ATTEMPT;
  process.env.GITHUB_RUN_ATTEMPT = '2';
  try {
    await reportMacosCapacity({ ...fixture, partitions: [2], allowRetry: false });
  } finally {
    if (oldAttempt === undefined) delete process.env.GITHUB_RUN_ATTEMPT;
    else process.env.GITHUB_RUN_ATTEMPT = oldAttempt;
  }
  assert.equal(fixture.calls[0].args.attempt_number, 2);
  assert.equal(fixture.calls[0].args.run_id, 123);
  assert.deepEqual(fixture.calls.map(call => call.route), ['jobs', 'annotations']);
  assert.equal(fixture.calls[1].args.check_run_id, 1);
  assert.match(fixture.errors[0], /hosted runner capacity \(not acquired\)/);
  assert.deepEqual(fixture.outputs.retry_partitions, []);
});

test('API failures cannot manufacture a capacity classification', async () => {
  const fixture = apiFixture();
  fixture.github.paginate = async () => { throw new Error('provider unavailable'); };
  await assert.rejects(reportMacosCapacity({ ...fixture, partitions: [2] }), /provider unavailable/);
  assert.deepEqual(fixture.errors, []);
  assert.deepEqual(fixture.outputs, {});
});

const clippy = { ...unacquired(), name: 'full_validation / macos_clippy',
  conclusion: 'success', labels: ['macos-15'] };

test('only the capacity-missed partition is scheduled for one retry', async () => {
  const missed = unacquired();
  const passed = { ...missed, name: 'full_validation / test_macos_partition (1/2)', conclusion: 'success' };
  const fixture = apiFixture([clippy, passed, missed]);
  await reportMacosCapacity({ ...fixture, clippy: true, partitions: [1, 2] });
  assert.deepEqual(fixture.outputs.retry_partitions, [2]);
  assert.equal(fixture.outputs.retry_clippy, false);
  assert.match(fixture.summary, /1 retry/);
  const clippyOnly = apiFixture([{ ...clippy, conclusion: 'cancelled' }]);
  await reportMacosCapacity({ ...clippyOnly, clippy: true, partitions: [] });
  assert.equal(clippyOnly.outputs.retry_clippy, true);
});

test('a Mac failure, a mixed run, and missing evidence never schedule retries', async () => {
  const missed = unacquired();
  const failed = { ...clippy, conclusion: 'failure' };
  for (const [jobs, partitions] of [
    [[failed], []],
    [[failed, missed], [2]],
    [[missed], [2]],
    [[clippy, missed, missed], [2]],
    [[clippy, { ...missed, head_sha: 'b'.repeat(40) }], [2]],
  ]) {
    const fixture = apiFixture(jobs);
    await reportMacosCapacity({ ...fixture, clippy: true, partitions });
    assert.deepEqual(fixture.outputs.retry_partitions, []);
    assert.equal(fixture.outputs.retry_clippy, false);
  }
});

test('a second capacity miss fails with an exhausted retry summary', async () => {
  const missed = { ...unacquired(), name: 'full_validation / test_macos_partition_retry (2/2)' };
  const fixture = apiFixture([missed]);
  const needs = {
    test_macos_partition: { result: 'cancelled' },
    macos_retry_plan: { result: 'success', outputs: { retry_clippy: 'false', retry_partitions: '[2]' } },
    test_macos_partition_retry: { result: 'cancelled' },
  };
  await assert.rejects(requireMacosValidation({ ...fixture, needs, partitionsRequired: true }),
    /Required macOS validation did not succeed/);
  assert.match(fixture.summary, /capacity, retries exhausted/);

  needs.test_macos_partition_retry.result = 'success';
  const recovered = apiFixture([{ ...missed, conclusion: 'success' }]);
  await requireMacosValidation({ ...recovered, needs, partitionsRequired: true });
  assert.match(recovered.summary, /Required macOS jobs passed/);
});

const selection = ['self-hosted', 'macOS', 'ARM64', 'nils-macos'];
const runner = JSON.stringify(selection);

test('a selected self-hosted runner keeps the hosted validation result and single retry', async () => {
  const missed = { ...unacquired(), labels: selection,
    annotations: undefined };
  const passed = { ...missed, name: 'full_validation / test_macos_partition (1/2)', conclusion: 'success' };
  const selectedClippy = { ...clippy, labels: selection };
  const success = apiFixture([selectedClippy, passed, { ...missed, conclusion: 'success' }]);
  assert.equal(await reportMacosCapacity({ ...success, runner, clippy: true, partitions: [1, 2] }), true);
  assert.deepEqual(success.errors, []);

  const capacity = apiFixture([selectedClippy, passed, missed]);
  const paginate = capacity.github.paginate;
  capacity.github.paginate = async (route, args) => route === 'jobs' ? paginate(route, args)
    : [{ annotation_level: 'failure', message: message.replace('hosted', 'self-hosted') }];
  await reportMacosCapacity({ ...capacity, runner, clippy: true, partitions: [1, 2] });
  assert.deepEqual(capacity.outputs.retry_partitions, [2]);
  assert.match(capacity.summary, /self-hosted runner capacity \(not acquired\)/);

  // A job that ran anywhere other than the selection is not evidence.
  const elsewhere = apiFixture([clippy]);
  assert.equal(await reportMacosCapacity({ ...elsewhere, runner, clippy: true, partitions: [] }), false);
});

test('the final macOS check accepts a retry that ran on the selected runner', async () => {
  const retried = { ...unacquired(), name: 'full_validation / test_macos_partition_retry (2/2)',
    labels: selection, conclusion: 'success' };
  const needs = {
    test_macos_partition: { result: 'cancelled' },
    macos_retry_plan: { result: 'success', outputs: { retry_clippy: 'false', retry_partitions: '[2]' } },
    test_macos_partition_retry: { result: 'success' },
  };
  const fixture = apiFixture([retried]);
  await requireMacosValidation({ ...fixture, runner, needs, partitionsRequired: true });
  assert.match(fixture.summary, /Required macOS jobs passed/);
});

// Issue #4020: a corrupt action-manifest download fails the runner's `Set up
// job` step before any user step runs. The evidence run carries the manifest
// load failure plus the parser errors and a capacity notice below.
const setupError = 'Failed to load Swatinem/rust-cache/v2/action.yml';
const setupAnnotations = [
  { annotation_level: 'failure', message: setupError },
  { annotation_level: 'failure', message: "System.ArgumentException: Unexpected type '' encountered while reading 'action manifest root'. The type 'MappingToken' was expected.\n   at GitHub.DistributedTask.ObjectTemplating.Tokens.TemplateTokenExtensions.AssertMapping(TemplateToken value, String objectDescription)\n   at GitHub.Runner.Worker.ActionManifestManagerLegacy.Load(IExecutionContext executionContext, String manifestFile)" },
  { annotation_level: 'notice', message: 'Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.' },
];
function setupFailed(extra = {}) {
  return {
    name: 'full_validation / test_macos_partition (2/2)',
    conclusion: 'failure', status: 'completed', head_sha: sha,
    labels: ['macos-15'], runner_id: 12, runner_name: 'assigned-runner',
    check_run_url: 'https://api.github.com/repos/example/project/check-runs/2',
    steps: [{ number: 1, name: 'Set up job', status: 'completed', conclusion: 'failure' }],
    annotations: setupAnnotations,
    ...extra,
  };
}

test('only the complete set-up failure signature with an allowlisted error is retryable', () => {
  assert.equal(typeof setupErrorReason, 'function');
  const base = setupFailed();
  for (const change of [
    { conclusion: 'cancelled' }, { conclusion: 'success' }, { conclusion: 'timed_out' },
    { steps: [] }, { steps: undefined },
    { steps: [{ number: 1, name: 'Set up job', status: 'completed', conclusion: 'success' }] },
    { steps: [{ number: 1, name: 'Set up job', status: 'completed', conclusion: 'failure' },
               { number: 2, name: 'Checkout', status: 'completed', conclusion: 'failure' }] },
    { steps: [{ number: 1, name: 'Set up job', status: 'completed', conclusion: 'failure' },
               { number: 2, name: 'Checkout', status: 'completed', conclusion: 'success' }] },
    { steps: [{ number: 1, name: 'Set up job', status: 'completed', conclusion: 'failure' },
               { number: 2, name: 'Nextest partition (instrumented)', status: 'in_progress', conclusion: null }] },
    { annotations: [] },
    { annotations: [{ annotation_level: 'notice', message: setupError }] },
    { annotations: [{ annotation_level: 'failure', message: 'The runner could not prepare the workspace.' }] },
    // Exact full-message comparison, never a loose substring match:
    { annotations: [{ annotation_level: 'failure', message: `Step aborted: ${setupError}` }] },
    { annotations: [{ annotation_level: 'failure', message: `${setupError} (transient?)` }] },
    { labels: ['ubuntu-latest'] }, { name: 'test' },
  ]) {
    assert.equal(setupErrorReason([{ ...base, ...change }]), '', JSON.stringify(change));
  }
  const reason = setupErrorReason([base]);
  assert.match(reason, /provider set-up error \(allowlisted\)/);
  assert.ok(reason.includes(setupError), reason);
});

test('a set-up failure with an allowlisted provider error schedules exactly one retry', async () => {
  const passed = { ...setupFailed(), name: 'full_validation / test_macos_partition (1/2)',
    conclusion: 'success',
    steps: [{ number: 1, name: 'Set up job', status: 'completed', conclusion: 'success' }] };
  const fixture = apiFixture([passed, setupFailed()], setupAnnotations);
  await reportMacosCapacity({ ...fixture, partitions: [1, 2] });
  assert.deepEqual(fixture.outputs.retry_partitions, [2]);
  assert.equal(fixture.outputs.retry_clippy, false);
  assert.ok(fixture.summary.includes(setupError));
  assert.match(fixture.summary, /Retrying the affected jobs/);
});

test('a skipped step after the set-up failure is not a user step that ran', async () => {
  const skipped = setupFailed({
    steps: [
      { number: 1, name: 'Set up job', status: 'completed', conclusion: 'failure' },
      { number: 2, name: 'Checkout', status: 'completed', conclusion: 'skipped' },
    ],
  });
  const fixture = apiFixture([skipped], setupAnnotations);
  await reportMacosCapacity({ ...fixture, partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, [2]);
});

test('an unknown set-up annotation never schedules a retry', async () => {
  const fixture = apiFixture([setupFailed()],
    [{ annotation_level: 'failure', message: 'The runner could not prepare the workspace.' }]);
  await reportMacosCapacity({ ...fixture, partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, []);
  assert.equal(fixture.outputs.retry_clippy, false);
  assert.match(fixture.errors[0], /required macOS jobs did not pass/);
});

test('a failure after any user step ran never schedules a retry', async () => {
  const userFailure = setupFailed({
    steps: [
      { number: 1, name: 'Set up job', status: 'completed', conclusion: 'success' },
      { number: 2, name: 'Checkout', status: 'completed', conclusion: 'success' },
      { number: 3, name: 'Nextest partition (instrumented)', status: 'completed', conclusion: 'failure' },
    ],
  });
  const failedSetupPlusUser = setupFailed({
    steps: [
      { number: 1, name: 'Set up job', status: 'completed', conclusion: 'failure' },
      { number: 2, name: 'Checkout', status: 'completed', conclusion: 'failure' },
    ],
  });
  for (const job of [userFailure, failedSetupPlusUser]) {
    const fixture = apiFixture([job], setupAnnotations);
    await reportMacosCapacity({ ...fixture, partitions: [2] });
    assert.deepEqual(fixture.outputs.retry_partitions, []);
    assert.equal(fixture.outputs.retry_clippy, false);
  }
});

test('set-up failure evidence from another commit never schedules a retry', async () => {
  const fixture = apiFixture([setupFailed({ head_sha: 'b'.repeat(40) })], setupAnnotations);
  await reportMacosCapacity({ ...fixture, partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, []);
  assert.equal(fixture.outputs.retry_clippy, false);
});

test('a mixed run with a real failure never schedules a set-up retry', async () => {
  const genuine = { ...setupFailed(), name: 'full_validation / macos_clippy',
    steps: [
      { number: 1, name: 'Set up job', status: 'completed', conclusion: 'success' },
      { number: 2, name: 'Compile and lint affected packages including integration tests',
        status: 'completed', conclusion: 'failure' },
    ] };
  const fixture = apiFixture([genuine, setupFailed()], setupAnnotations);
  await reportMacosCapacity({ ...fixture, clippy: true, partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, []);
  assert.equal(fixture.outputs.retry_clippy, false);
});

test('a second set-up failure fails with an exhausted retry summary; a recovered retry passes', async () => {
  const retried = setupFailed({ name: 'full_validation / test_macos_partition_retry (2/2)' });
  const needs = {
    test_macos_partition: { result: 'failure' },
    macos_retry_plan: { result: 'success', outputs: { retry_clippy: 'false', retry_partitions: '[2]' } },
    test_macos_partition_retry: { result: 'failure' },
  };
  const fixture = apiFixture([retried], setupAnnotations);
  await assert.rejects(requireMacosValidation({ ...fixture, needs, partitionsRequired: true }),
    /Required macOS validation did not succeed/);
  assert.match(fixture.summary, /set-up error, retries exhausted/);
  assert.ok(fixture.summary.includes(setupError));

  needs.test_macos_partition_retry.result = 'success';
  const recovered = apiFixture([{ ...retried, conclusion: 'success' }], setupAnnotations);
  await requireMacosValidation({ ...recovered, needs, partitionsRequired: true });
  assert.match(recovered.summary, /Required macOS jobs passed/);
});

// A merge group may spend three retry waves (suffixes _retry, _retry2, _retry3);
// every other event keeps one.
function queueFixture(jobs) {
  const fixture = apiFixture(jobs);
  fixture.context = { ...fixture.context, eventName: 'merge_group' };
  return fixture;
}
const waveJob = (suffix, conclusion) => ({ ...unacquired(), conclusion,
  name: `full_validation / test_macos_partition${suffix} (2/2)` });

test('a merge group retries a capacity miss again until the third wave', async () => {
  for (const [retriesUsed, suffix] of [[1, '_retry'], [2, '_retry2']]) {
    const fixture = queueFixture([waveJob(suffix, 'cancelled')]);
    await reportMacosCapacity({ ...fixture, partitions: [2], retriesUsed });
    assert.deepEqual(fixture.outputs.retry_partitions, [2], suffix);
    assert.deepEqual(fixture.errors, []);
  }
  const exhausted = queueFixture([waveJob('_retry3', 'cancelled')]);
  await reportMacosCapacity({ ...exhausted, partitions: [2], retriesUsed: 3 });
  assert.deepEqual(exhausted.outputs.retry_partitions, []);
  assert.match(exhausted.summary, /capacity, retries exhausted/);
  assert.match(exhausted.summary, /3 retries/);
});

test('other events and a real failure never get a further wave', async () => {
  const pushed = apiFixture([waveJob('_retry', 'cancelled')]);
  await reportMacosCapacity({ ...pushed, partitions: [2], retriesUsed: 1 });
  assert.deepEqual(pushed.outputs.retry_partitions, []);
  assert.match(pushed.summary, /1 retry/);
  const failed = queueFixture([{ ...waveJob('_retry', 'failure'), annotations: [] }]);
  await reportMacosCapacity({ ...failed, partitions: [2], retriesUsed: 1 });
  assert.deepEqual(failed.outputs.retry_partitions, []);
  assert.match(failed.summary, /required macOS jobs did not pass/);
});

function waveNeeds(lastWave, retryResult) {
  const needs = {
    macos_clippy: { result: 'success' },
    test_macos_partition: { result: 'cancelled' },
    macos_retry_plan: { result: 'success', outputs: { retry_clippy: 'false', retry_partitions: '[2]' } },
    test_macos_partition_retry: { result: 'cancelled' },
  };
  if (lastWave >= 2) {
    needs.macos_retry_plan2 = { result: 'success', outputs: { retry_clippy: 'false', retry_partitions: '[2]' } };
    needs.test_macos_partition_retry2 = { result: retryResult };
  }
  return needs;
}

test('the gate passes when a later wave acquires the missed partition', async () => {
  const fixture = queueFixture([waveJob('_retry2', 'success')]);
  await requireMacosValidation({ ...fixture, needs: waveNeeds(2, 'success'), partitionsRequired: true });
  assert.match(fixture.summary, /Required macOS jobs passed/);
});

test('the gate still fails on a real failure or a further capacity miss in a later wave', async () => {
  const failed = queueFixture([{ ...waveJob('_retry2', 'failure'), annotations: [] }]);
  await assert.rejects(requireMacosValidation({ ...failed, needs: waveNeeds(2, 'failure'), partitionsRequired: true }),
    /Required macOS validation did not succeed/);
  const missed = queueFixture([waveJob('_retry2', 'cancelled')]);
  await assert.rejects(requireMacosValidation({ ...missed, needs: waveNeeds(2, 'cancelled'), partitionsRequired: true }),
    /Required macOS validation did not succeed/);
  // The wave-two plan ran, found no capacity-only miss, and scheduled nothing.
  const stopped = queueFixture([]);
  const needs = waveNeeds(2, 'skipped');
  needs.macos_retry_plan2.outputs = { retry_clippy: 'false', retry_partitions: '[]' };
  await assert.rejects(requireMacosValidation({ ...stopped, needs, partitionsRequired: true }),
    /Required macOS validation did not succeed/);
});
