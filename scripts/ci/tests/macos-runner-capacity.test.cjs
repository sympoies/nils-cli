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
  assert.match(capacityReason([{ ...unacquired(), name: 'test_macos_partition (1/2)', labels: ['macos-15'] }]),
    /hosted runner capacity \(not acquired\): test_macos_partition \(1\/2\)/);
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

test('only the capacity-missed partition is scheduled for one retry', async () => {
  const missed = unacquired();
  const passed = { ...missed, name: 'full_validation / test_macos_partition (1/2)', conclusion: 'success' };
  const fixture = apiFixture([passed, missed]);
  await reportMacosCapacity({ ...fixture, partitions: [1, 2] });
  assert.deepEqual(fixture.outputs.retry_partitions, [2]);
  assert.match(fixture.summary, /1 retry/);
});

test('a Mac failure, a mixed run, and missing evidence never schedule retries', async () => {
  const missed = unacquired();
  const passed = partitionJob(1, ['macos-15']);
  const failed = { ...passed, conclusion: 'failure' };
  for (const [jobs, partitions] of [
    [[failed], [1]],
    [[failed, missed], [1, 2]],
    [[missed], [1, 2]],
    [[passed, missed, missed], [1, 2]],
    [[passed, { ...missed, head_sha: 'b'.repeat(40) }], [1, 2]],
  ]) {
    const fixture = apiFixture(jobs);
    await reportMacosCapacity({ ...fixture, partitions });
    assert.deepEqual(fixture.outputs.retry_partitions, []);
  }
});

// The verdict reads one chain of jobs per partition. `chain` names one
// partition's jobs; the other partition passed in the first wave.
function chain(partition, jobs) {
  const needs = { [`test_macos_partition_p${3 - partition}`]: { result: 'success' } };
  for (const [name, value] of Object.entries(jobs)) needs[`${name}_p${partition}`] = value;
  return needs;
}

test('a second capacity miss fails with an exhausted retry summary', async () => {
  const missed = { ...unacquired(), name: 'full_validation / test_macos_partition_retry (2/2)' };
  const fixture = apiFixture([missed]);
  const needs = chain(2, {
    test_macos_partition: { result: 'cancelled' },
    macos_retry_plan: { result: 'success', outputs: { retry_partitions: '[2]' } },
    test_macos_partition_retry: { result: 'cancelled' },
  });
  await assert.rejects(requireMacosValidation({ ...fixture, needs, partitionsRequired: true }),
    /Required macOS validation did not succeed/);
  assert.match(fixture.summary, /capacity, retries exhausted/);

  needs.test_macos_partition_retry_p2.result = 'success';
  const recovered = apiFixture([{ ...missed, conclusion: 'success' }]);
  await requireMacosValidation({ ...recovered, needs, partitionsRequired: true });
  assert.match(recovered.summary, /Required macOS jobs passed/);
});

const selection = ['self-hosted', 'macOS', 'ARM64', 'nils-macos'];
const runner = JSON.stringify(selection);

// Wave 0 puts partition 2 on the selected runner (the self-hosted seat) and the
// rest on hosted; each retry wave moves a job to the other pool.
const partitionJob = (number, labels, extra = {}) => ({ ...unacquired(),
  name: `full_validation / test_macos_partition${extra.retry || ''} (${number}/2)`, labels,
  conclusion: 'success', ...extra.job });
const merge = fixture => { fixture.context.eventName = 'merge_group'; return fixture; };

test('with a runner selected, the first wave splits the partitions across both pools', async () => {
  const success = apiFixture([partitionJob(1, ['macos-15']), partitionJob(2, selection)]);
  assert.equal(await reportMacosCapacity({ ...success, runner, partitions: [1, 2] }), true);
  assert.deepEqual(success.errors, []);

  // A job that ran in the other pool than its routing is not evidence.
  const swapped = apiFixture([partitionJob(1, selection), partitionJob(2, ['macos-15'])]);
  assert.equal(await reportMacosCapacity({ ...swapped, runner, partitions: [1, 2] }), false);
  // Unset, every job is hosted.
  const hosted = apiFixture([partitionJob(1, ['macos-15']), partitionJob(2, ['macos-15'])]);
  assert.equal(await reportMacosCapacity({ ...hosted, partitions: [1, 2] }), true);
});

test('a hosted miss retries on the seat and a seat miss retries on hosted', async () => {
  const hostedMiss = apiFixture([{ ...unacquired(), name: 'full_validation / test_macos_partition (1/2)' },
    partitionJob(2, selection)]);
  await reportMacosCapacity({ ...hostedMiss, runner, partitions: [1, 2] });
  assert.deepEqual(hostedMiss.outputs, { retry_partitions: [1] });
  assert.match(hostedMiss.summary, /hosted runner capacity \(not acquired\)/);

  const seatMiss = apiFixture([partitionJob(1, ['macos-15']),
    { ...unacquired(), labels: selection }]);
  const paginate = seatMiss.github.paginate;
  seatMiss.github.paginate = async (route, args) => route === 'jobs' ? paginate(route, args)
    : [{ annotation_level: 'failure', message: message.replace('hosted', 'self-hosted') }];
  await reportMacosCapacity({ ...seatMiss, runner, partitions: [1, 2] });
  assert.deepEqual(seatMiss.outputs.retry_partitions, [2]);
  assert.match(seatMiss.summary, /self-hosted runner capacity \(not acquired\)/);
});

test('retry waves run each job in the opposite pool and keep the retry budget', async () => {
  const retry = { retry: '_retry' };
  // Wave 1: partition 1 moves to the seat, partition 2 to hosted.
  const passed = merge(apiFixture([partitionJob(1, selection, retry), partitionJob(2, ['macos-15'], retry)]));
  assert.equal(await reportMacosCapacity({ ...passed, runner, partitions: [1, 2], retriesUsed: 1 }), true);

  const same = merge(apiFixture([partitionJob(1, ['macos-15'], retry)]));
  assert.equal(await reportMacosCapacity({ ...same, runner, partitions: [1], retriesUsed: 1 }), false);

  // Wave 2 returns to the first-wave pools.
  const second = { retry: '_retry2' };
  const back = merge(apiFixture([partitionJob(1, ['macos-15'], second), partitionJob(2, selection, second)]));
  assert.equal(await reportMacosCapacity({ ...back, runner, partitions: [1, 2], retriesUsed: 2 }), true);

  // The retry wave can miss capacity too; the merge-group budget schedules another wave.
  const capacity = merge(apiFixture([{ ...partitionJob(1, selection, retry), conclusion: 'cancelled', steps: [], runner_id: 0, runner_name: '' }]));
  const paginate = capacity.github.paginate;
  capacity.github.paginate = async (route, args) => route === 'jobs' ? paginate(route, args)
    : [{ annotation_level: 'failure', message: message.replace('hosted', 'self-hosted') }];
  await reportMacosCapacity({ ...capacity, runner, partitions: [1], retriesUsed: 1 });
  assert.deepEqual(capacity.outputs.retry_partitions, [1]);
});

test('the final macOS check accepts a retry that ran on the other pool', async () => {
  const retried = partitionJob(1, selection, { retry: '_retry' });
  const needs = chain(1, {
    test_macos_partition: { result: 'cancelled' },
    macos_retry_plan: { result: 'success', outputs: { retry_partitions: '[1]' } },
    test_macos_partition_retry: { result: 'success' },
  });
  const fixture = merge(apiFixture([retried]));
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
  }
});

test('set-up failure evidence from another commit never schedules a retry', async () => {
  const fixture = apiFixture([setupFailed({ head_sha: 'b'.repeat(40) })], setupAnnotations);
  await reportMacosCapacity({ ...fixture, partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, []);
});

test('a mixed run with a real failure never schedules a set-up retry', async () => {
  const genuine = { ...setupFailed(), name: 'full_validation / test_macos_partition (1/2)',
    steps: [
      { number: 1, name: 'Set up job', status: 'completed', conclusion: 'success' },
      { number: 2, name: 'Compile and lint affected packages including integration tests',
        status: 'completed', conclusion: 'failure' },
    ] };
  const fixture = merge(apiFixture([genuine, setupFailed()], setupAnnotations));
  await reportMacosCapacity({ ...fixture, partitions: [1, 2] });
  assert.deepEqual(fixture.outputs.retry_partitions, []);
  const needs = chain(2, {
    test_macos_partition: { result: 'failure' },
    macos_retry_plan: { result: 'success', outputs: { retry_partitions: '[]' } },
  });
  await assert.rejects(requireMacosValidation({ ...fixture, needs, partitionsRequired: true }),
    /Required macOS validation did not succeed/);
});

test('a second set-up failure fails with an exhausted retry summary; a recovered retry passes', async () => {
  const retried = setupFailed({ name: 'full_validation / test_macos_partition_retry (2/2)' });
  const needs = chain(2, {
    test_macos_partition: { result: 'failure' },
    macos_retry_plan: { result: 'success', outputs: { retry_partitions: '[2]' } },
    test_macos_partition_retry: { result: 'failure' },
  });
  const fixture = apiFixture([retried], setupAnnotations);
  await assert.rejects(requireMacosValidation({ ...fixture, needs, partitionsRequired: true }),
    /Required macOS validation did not succeed/);
  assert.match(fixture.summary, /set-up error, retries exhausted/);
  assert.ok(fixture.summary.includes(setupError));

  needs.test_macos_partition_retry_p2.result = 'success';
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
  const needs = chain(2, {
    test_macos_partition: { result: 'cancelled' },
    macos_retry_plan: { result: 'success', outputs: { retry_partitions: '[2]' } },
    test_macos_partition_retry: { result: 'cancelled' },
  });
  if (lastWave >= 2) {
    needs.macos_retry_plan2_p2 = { result: 'success', outputs: { retry_partitions: '[2]' } };
    needs.test_macos_partition_retry2_p2 = { result: retryResult };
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
  needs.macos_retry_plan2_p2.outputs = { retry_partitions: '[]' };
  await assert.rejects(requireMacosValidation({ ...stopped, needs, partitionsRequired: true }),
    /Required macOS validation did not succeed/);
});

test('a prose-only merge group needs no macOS jobs', async () => {
  const fixture = queueFixture([]);
  const needs = { test_macos_partition: { result: 'skipped' } };
  await assert.doesNotReject(requireMacosValidation({ ...fixture, needs, partitionsRequired: false }));
  assert.deepEqual(fixture.calls, []);
});

// Issue #4913: a self-hosted seat's job-started hook refuses a job whose
// available memory is below the admission floor. The runner logs the refusal
// and exits 78; the runner-injected `Set up runner` step fails after
// `Set up job` succeeded, every user step is skipped, and only the runner's
// post steps and the workflow's always() cleanup steps complete. Captured
// from merge-group runs 50253603886 and 50261490589 on 2026-12-18.
const seatSelection = ['self-hosted', 'nils-macos'];
const admissionRefusal = 'Process completed with exit code 78.';
const admissionAnnotations = [{ annotation_level: 'failure', message: admissionRefusal }];
const replaceStep = (steps, name, conclusion) =>
  steps.map(entry => (entry.name === name ? { ...entry, conclusion } : entry));
function admissionRefused(extra = {}) {
  const step = (number, name, conclusion) => ({ number, name, status: 'completed', conclusion });
  return {
    name: 'full_validation / test_macos_partition (2/2)',
    conclusion: 'failure', status: 'completed', head_sha: sha,
    labels: [...seatSelection], runner_id: 100, runner_name: 'nils-seat-1',
    check_run_url: 'https://api.github.com/repos/example/project/check-runs/3',
    steps: [
      step(1, 'Set up job', 'success'),
      step(2, 'Set up runner', 'failure'),
      step(3, 'Configure gate reports', 'skipped'),
      step(4, 'Checkout', 'skipped'),
      step(5, 'Set up Rust', 'skipped'),
      step(6, 'Cache cargo', 'skipped'),
      step(7, 'Compile and lint affected packages including integration tests', 'skipped'),
      step(8, 'Upload macOS scope and validation receipt', 'skipped'),
      step(9, 'Set up Node.js', 'skipped'),
      step(10, 'Set up Python for schema fixtures', 'skipped'),
      step(11, 'Install schema fixture dependency', 'skipped'),
      step(12, 'Install bash + ripgrep + tmux', 'skipped'),
      step(13, 'Install cargo-nextest + cargo-llvm-cov', 'skipped'),
      step(14, 'Nextest partition (instrumented)', 'skipped'),
      step(15, 'Upload partition LCOV', 'skipped'),
      step(16, 'Cleanup coverage outputs (avoid bloating cache)', 'success'),
      step(17, 'Locate JUnit report', 'success'),
      step(18, 'Publish JUnit report', 'skipped'),
      step(19, 'Upload JUnit XML', 'skipped'),
      step(20, 'Complete runner', 'success'),
      step(21, 'Complete job', 'success'),
    ],
    annotations: [...admissionAnnotations],
    ...extra,
  };
}

test('an admission-floor refusal at the runner set-up step schedules the retry wave', async () => {
  const fixture = apiFixture([admissionRefused()], admissionAnnotations);
  await reportMacosCapacity({ ...fixture, runner: JSON.stringify(seatSelection), partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, [2]);
  assert.match(fixture.summary, /runner admission rejection/);
  assert.deepEqual(fixture.errors, []);
});

test('the same refusal annotation on a hosted job is not retried', async () => {
  const hosted = admissionRefused({ labels: ['macos-15'], runner_id: 12, runner_name: 'assigned-runner' });
  const fixture = apiFixture([hosted], admissionAnnotations);
  await reportMacosCapacity({ ...fixture, partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, []);
  assert.match(fixture.errors[0], /required macOS jobs did not pass/);
});

test('a failed user step on the seat is not retried', async () => {
  const steps = replaceStep(replaceStep(admissionRefused().steps, 'Set up runner', 'success'),
    'Nextest partition (instrumented)', 'failure');
  const fixture = apiFixture([admissionRefused({ steps })], admissionAnnotations);
  await reportMacosCapacity({ ...fixture, runner: JSON.stringify(seatSelection), partitions: [2] });
  assert.deepEqual(fixture.outputs.retry_partitions, []);
  assert.match(fixture.errors[0], /required macOS jobs did not pass/);
});

test('only the complete admission-refusal signature on a self-hosted job is retryable', () => {
  const base = admissionRefused();
  for (const change of [
    { conclusion: 'cancelled' }, { conclusion: 'success' }, { conclusion: 'timed_out' },
    // No failed step at all, a user step that ran, and a second failure.
    { steps: replaceStep(base.steps, 'Set up runner', 'success') },
    { steps: replaceStep(base.steps, 'Checkout', 'success') },
    { steps: replaceStep(base.steps, 'Cleanup coverage outputs (avoid bloating cache)', 'failure') },
    // The refusal annotation only ever comes from a self-hosted seat's hook.
    { labels: ['macos-15'] }, { labels: ['ubuntu-latest'] },
    { annotations: [] },
    { annotations: [{ annotation_level: 'notice', message: admissionRefusal }] },
    // Exact full-message comparison, never a loose substring match:
    { annotations: [{ annotation_level: 'failure', message: 'Process completed with exit code 78' }] },
    { annotations: [{ annotation_level: 'failure', message: 'Process completed with exit code 79.' }] },
    { annotations: [{ annotation_level: 'failure', message: `Step aborted: ${admissionRefusal}` }] },
    { name: 'test' },
  ]) {
    assert.equal(setupErrorReason([{ ...base, ...change }]), '', JSON.stringify(change));
  }
  const reason = setupErrorReason([base]);
  assert.match(reason, /runner admission rejection/);
  assert.ok(reason.includes(admissionRefusal), reason);
});
