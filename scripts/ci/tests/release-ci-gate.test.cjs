#!/usr/bin/env node

const assert = require("node:assert/strict");
const test = require("node:test");

// Release reuse must prove the full reusable workflow, never a scoped job with
// the same leaf name. This suite stays in the existing required CI entrypoint.
const {
  findReusableValidation,
  requireReleaseValidation,
} = require('../../../.github/scripts/release-validation-reuse.cjs');

const reuseSha = '1'.repeat(40);
const queueSha = '2'.repeat(40);
const reuseTree = '3'.repeat(40);
const reuseRepo = { owner: 'example', repo: 'cli' };
const reuseContext = { repo: reuseRepo, sha: reuseSha };
const fullJobNames = ['test', 'test_macos', 'coverage', 'test_containment', 'cargo-deny (advisories + bans)', 'gate', 'macos_check'];
function reuseFixture() {
  const state = {
    runs: [{
      id: 42, event: 'merge_group', status: 'completed', conclusion: 'success',
      head_sha: reuseSha, repository: { full_name: 'example/cli' },
      head_repository: { full_name: 'example/cli' },
      html_url: 'https://github.com/example/cli/actions/runs/42',
    }],
    jobs: fullJobNames.map(name => ({
      name: `full_validation / ${name}`, status: 'completed', conclusion: 'success',
      steps: [{ name: 'Full validation marker', status: 'completed', conclusion: 'success' }],
    })),
    commits: Object.fromEntries([reuseSha, queueSha].map(sha =>
      [sha, { sha, commit: { tree: { sha: reuseTree } } }])),
    queries: [],
  };
  const github = { rest: {
    actions: {
      listWorkflowRuns: async params => {
        state.queries.push(params);
        return { data: { workflow_runs: state.runs.filter(run => !params.head_sha || run.head_sha === params.head_sha) } };
      },
      listJobsForWorkflowRun: async () => ({ data: { jobs: state.jobs } }),
    },
    repos: { getCommit: async ({ ref }) => ({ data: state.commits[ref] }) },
  } };
  const logs = [];
  const core = { info: message => logs.push(message), warning: message => logs.push(message) };
  return { state, github, core, logs };
}

test('release reuses full Linux/macOS/coverage/containment/dependency evidence on its exact SHA', async () => {
  const f = reuseFixture();
  const receipt = await findReusableValidation({ ...f, context: reuseContext });
  assert.equal(receipt.runId, 42);
  assert.equal(receipt.sha, reuseSha);
  assert.equal(f.state.queries[0].workflow_id, 'ci.yml');
  assert.equal(f.state.queries[0].event, 'merge_group');
  assert.equal(f.state.queries[0].head_sha, reuseSha);
});

test('release reuses a queue commit only after verifying its identical tree', async () => {
  const f = reuseFixture();
  f.state.runs[0].head_sha = queueSha;
  const receipt = await findReusableValidation({ ...f, context: reuseContext });
  assert.equal(receipt.sha, queueSha);
  assert.equal(receipt.tree, reuseTree);
});

for (const [label, mutate] of Object.entries({
  'missing macOS': s => { s.jobs = s.jobs.filter(j => j.name !== 'full_validation / test_macos'); },
  'skipped Linux': s => { s.jobs[0].conclusion = 'skipped'; },
  'failed macOS': s => { s.jobs[1].conclusion = 'failure'; },
  'cancelled coverage': s => { s.jobs[2].conclusion = 'cancelled'; },
  'missing containment': s => { s.jobs.splice(3, 1); },
  'missing dependency policy': s => { s.jobs.splice(4, 1); },
  'missing gate': s => { s.jobs = s.jobs.filter(j => j.name !== 'full_validation / gate'); },
  'scoped Linux': s => { s.jobs[0].steps = []; },
  'scoped macOS': s => { s.jobs[1].steps = []; },
  'missing coverage marker': s => { s.jobs[2].steps = []; },
  'failed full gate': s => { s.jobs[5].conclusion = 'failure'; },
  'pending full gate': s => { s.jobs[5].status = 'in_progress'; },
  'skipped macOS check': s => { s.jobs[6].conclusion = 'skipped'; },
  'cancelled macOS check': s => { s.jobs[6].conclusion = 'cancelled'; },
  'missing macOS check': s => { s.jobs = s.jobs.filter(j => j.name !== 'full_validation / macos_check'); },
  'scoped jobs with green names': s => { s.jobs.forEach(j => { j.name = j.name.split(' / ')[1]; }); },
  'duplicate Linux jobs': s => { s.jobs.push({ ...s.jobs[0] }); },
  'pending run': s => { s.runs[0].status = 'in_progress'; },
  'failed job outside full validation': s => {
    s.runs[0].conclusion = 'failure';
    s.jobs.push({ name: 'test', status: 'completed', conclusion: 'failure', steps: [] });
  },
  'pull request run': s => { s.runs[0].event = 'pull_request'; },
  'foreign repository': s => { s.runs[0].repository.full_name = 'other/cli'; },
  'foreign head repository': s => { s.runs[0].head_repository.full_name = 'other/cli'; },
  'different tree': s => { s.runs[0].head_sha = queueSha; s.commits[queueSha].commit.tree.sha = '4'.repeat(40); },
  'unverifiable tree': s => { s.runs[0].head_sha = queueSha; delete s.commits[queueSha]; },
  'mismatched commit response': s => { s.runs[0].head_sha = queueSha; s.commits[queueSha].sha = reuseSha; },
  'malformed tree': s => { s.runs[0].head_sha = queueSha; s.commits[queueSha].commit.tree.sha = ''; },
  'no runs': s => { s.runs = []; },
})) {
  test(`release runs fallback validation for ${label}`, async () => {
    const f = reuseFixture();
    mutate(f.state);
    assert.equal(await findReusableValidation({ ...f, context: reuseContext }), null);
  });
}

// Replay merge-queue run 51158762084 (#5100): no hosted Mac took partition 1/2,
// its retry passed, and GitHub concluded the run as a failure.
const recovered = require('./fixtures/release-reuse-recovered-queue-run.json');
function recoveredFixture() {
  const f = reuseFixture();
  f.state.runs[0].conclusion = recovered.runConclusion;
  f.state.jobs = structuredClone(recovered.jobs);
  const job = name => f.state.jobs.find(row => row.name === `full_validation / ${name}`);
  return { ...f, job };
}
const firstAttempt = 'test_macos_partition (1/2)';
const retryAttempt = 'test_macos_partition_retry (1/2)';

test('a queue run whose capacity-cancelled macOS attempt passed on retry is reused', async () => {
  const f = recoveredFixture();
  assert.equal((await findReusableValidation({ ...f, context: reuseContext }))?.runId, 42);
});

for (const [label, mutate] of Object.entries({
  'an unsuccessful gate': f => { f.job('gate').conclusion = 'failure'; },
  'a partition that failed its tests': f => {
    Object.assign(f.job(firstAttempt), {
      conclusion: 'failure', runner_id: 7,
      steps: [{ name: 'Nextest partition (instrumented)', status: 'completed', conclusion: 'failure' }],
    });
  },
  'a cancelled partition without a retry': f => { f.state.jobs.splice(f.state.jobs.indexOf(f.job(retryAttempt)), 1); },
  'a cancelled partition whose retry was skipped': f => { f.job(retryAttempt).conclusion = 'skipped'; },
  'a retry of the other partition only': f => {
    f.job(retryAttempt).name = 'full_validation / test_macos_partition_retry (2/2)';
  },
  'a partition cancelled on a runner': f => { f.job(firstAttempt).runner_id = 7; },
  'a missing marker': f => { f.job('test_macos').steps = []; },
  'another tree': f => {
    f.state.runs[0].head_sha = queueSha;
    f.state.commits[queueSha].commit.tree.sha = '4'.repeat(40);
  },
  'a fork repository': f => { f.state.runs[0].head_repository.full_name = 'fork/cli'; },
})) {
  test(`the recovered queue run is refused with ${label}`, async () => {
    const f = recoveredFixture();
    mutate(f);
    assert.equal(await findReusableValidation({ ...f, context: reuseContext }), null);
  });
}

test('API failure runs fallback validation instead of authorizing reuse', async () => {
  const f = reuseFixture();
  f.github.rest.actions.listWorkflowRuns = async () => { throw new Error('unavailable'); };
  assert.equal(await findReusableValidation({ ...f, context: reuseContext }), null);
  assert.ok(f.logs.some(message => message.includes('unavailable')));
});

test('pagination includes required jobs beyond the first page', async () => {
  const f = reuseFixture();
  f.github.rest.actions.listJobsForWorkflowRun = async ({ page = 1 }) => ({
    data: { jobs: f.state.jobs.slice((page - 1) * 3, page * 3) },
  });
  f.github.paginate = async (method, params) => {
    const jobs = [];
    for (let page = 1; ; page += 1) {
      const { data } = await method({ ...params, page });
      jobs.push(...data.jobs);
      if (data.jobs.length < 3) return jobs;
    }
  };
  assert.equal((await findReusableValidation({ ...f, context: reuseContext })).runId, 42);
});

// The caller sees a non-success result when a first macOS attempt was cancelled
// for capacity, even if its retry and the final gate passed.
const gateRun = { runId: 7, attempt: 2 };
const finalGate = {
  name: 'full_validation / gate', status: 'completed', conclusion: 'success',
  run_id: gateRun.runId, run_attempt: gateRun.attempt, head_sha: reuseSha,
};
function gateRequest(jobs, needs) {
  return {
    github: {
      rest: { actions: { listJobsForWorkflowRunAttempt: 'jobs' } },
      paginate: async (method, params) => {
        assert.deepEqual([method, params.run_id, params.attempt_number], ['jobs', gateRun.runId, gateRun.attempt]);
        return jobs;
      },
    },
    context: { ...reuseContext, runId: gateRun.runId }, attempt: gateRun.attempt,
    authorization: 'success', reused: 'false', ...needs,
  };
}

test('a reused receipt or successful fallback is required, after authorization', async () => {
  for (const authorization of ['success', 'failure', 'cancelled', 'skipped', '']) {
    for (const reused of ['true', 'false', '', undefined]) {
      for (const fallback of ['success', 'failure', 'cancelled', 'skipped', '']) {
        const allowed = authorization === 'success' && (
          reused === 'true' ? fallback === 'skipped' : fallback === 'success');
        const check = async () => requireReleaseValidation(gateRequest([], { authorization, reused, fallback }));
        if (allowed) assert.equal(await check(), true);
        else await assert.rejects(check, /validation|authorization/i);
      }
    }
  }
});

test('a recovered macOS retry releases once the final gate of this exact run passed', async () => {
  for (const fallback of ['failure', 'cancelled']) {
    await assert.doesNotReject(async () => requireReleaseValidation(gateRequest([finalGate], { fallback })));
  }
});

test('a passed final gate never replaces authorization or a verified receipt', async () => {
  for (const needs of [{ authorization: 'failure' }, { reused: 'true' }]) {
    await assert.rejects(async () => requireReleaseValidation(
      gateRequest([finalGate], { fallback: 'failure', ...needs })), /validation|authorization/i);
  }
});

test('a run cancelled by a person has no successful final gate and stays refused', async () => {
  for (const conclusion of ['cancelled', 'failure', 'skipped']) {
    await assert.rejects(async () => requireReleaseValidation(
      gateRequest([{ ...finalGate, conclusion }], { fallback: 'cancelled' })), /validation/i);
  }
});

test('a release refuses a failed or foreign final gate', async () => {
  for (const change of [
    { conclusion: 'failure' }, { status: 'in_progress', conclusion: null },
    { run_attempt: 1 }, { head_sha: queueSha },
  ]) {
    await assert.rejects(async () => requireReleaseValidation(
      gateRequest([{ ...finalGate, ...change }], { fallback: 'failure' })), /validation/i);
  }
});
