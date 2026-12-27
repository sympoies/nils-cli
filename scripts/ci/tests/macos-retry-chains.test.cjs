'use strict';
// Replays the macOS jobs of full-validation.yml against one run attempt: a job
// starts only after every job it needs has ended, and the plan and verdict jobs
// run their real inline scripts.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');

const capacity = require('../../../.github/scripts/macos-runner-capacity.cjs');
const workflow = readFileSync(path.join(__dirname, '../../../.github/workflows/full-validation.yml'), 'utf8');
const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor;
const sha = 'a'.repeat(40);
const seat = ['self-hosted', 'nils-macos'];

// A job may reuse another job's steps through a YAML alias.
const anchors = new Map();
const jobs = workflow.split('\njobs:\n')[1].split(/^  (\w+):\n/m).slice(1)
  .reduce((all, part, index, parts) => (index % 2 ? all : [...all, [part, parts[index + 1]]]), [])
  .map(([id, body]) => {
    const needs = /^    needs: \[?([^\]\n]+)\]?$/m.exec(body)?.[1].split(', ') ?? [];
    const alias = /^    steps: \*(\w+)$/m.exec(body)?.[1];
    const steps = alias ? anchors.get(alias) : body.split(/^    steps:/m)[1] ?? '';
    const anchor = /^    steps: &(\w+)$/m.exec(body)?.[1];
    if (anchor) anchors.set(anchor, steps);
    const step = steps.split('\n      - name: ').find(part => part.includes("require('./.github/scripts/macos-runner-capacity.cjs')"));
    const jobEnv = /^    env:\n((?:      .+\n)+)/m.exec(body)?.[1] ?? '';
    return {
      id, needs,
      name: /^    name: (.+)$/m.exec(body)?.[1] ?? id,
      condition: /^    if: \$\{\{ (.+) \}\}$/m.exec(body)?.[1],
      matrix: /^        partition: (.+)$/m.exec(body)?.[1],
      env: [...jobEnv.matchAll(/^      ([A-Z_]+): (.+)$/gm), ...(step ?? '').matchAll(/^          ([A-Z_]+): (.+)$/gm)]
        .map(([, name, value]) => [name, value.replace(/^"(.*)"$/, '$1')]),
      script: step?.match(/          script: \|\n((?: {12}[^\n]*\n)+)/)?.[1],
    };
  });
const partitionJobs = jobs.filter(job => job.name.startsWith('test_macos_partition'));

// One macOS job as the jobs API reports it. Waves 0 and 2 put partition 2 on
// the seat; waves 1 and 3 put partition 1 there.
function attempt(partition, wave, state) {
  const suffix = ['', '_retry', '_retry2', '_retry3'][wave];
  const job = {
    name: `full_validation / test_macos_partition${suffix} (${partition}/2)`,
    head_sha: sha, status: 'completed', conclusion: state,
    labels: (partition === 2) !== (wave % 2 === 1) ? seat : ['macos-15'],
    runner_id: 7, runner_name: 'runner', steps: [{ name: 'Set up job', conclusion: 'success' }],
    check_run_url: 'https://api.github.com/repos/owner/repo/check-runs/1',
  };
  if (state === 'missed') Object.assign(job, { conclusion: 'cancelled', runner_id: 0, runner_name: '', steps: [] });
  if (state === 'failure') job.steps.push({ name: 'Nextest partition (plain)', conclusion: 'failure' });
  if (state === 'running') Object.assign(job, { status: 'in_progress', conclusion: null });
  return job;
}

async function runScript(job, api, state) {
  const outputs = {};
  const needsOf = id => state.get(id) ?? { result: 'skipped', outputs: {} };
  const env = Object.fromEntries(job.env.map(([name, value]) => {
    if (name === 'MACOS_RUNNER') return [name, JSON.stringify(seat)];
    if (name === 'MACOS_NEEDS') return [name, JSON.stringify(Object.fromEntries(job.needs.map(id => [id, needsOf(id)])))];
    const planned = /needs\.(\w+)\.outputs\.retry_partitions/.exec(value);
    if (planned) return [name, needsOf(planned[1]).outputs.retry_partitions];
    return [name, value.startsWith('${{') ? 'true' : value];
  }));
  const github = {
    rest: { actions: { listJobsForWorkflowRunAttempt: 'jobs' }, checks: { listAnnotations: 'annotations' } },
    paginate: async route => (route === 'jobs' ? api : [{
      annotation_level: 'failure',
      message: 'The job was not acquired by Runner of type hosted even after multiple attempts',
    }]),
  };
  const summary = { addRaw: () => summary, write: async () => {} };
  const core = { error() {}, summary, setOutput: (name, value) => { outputs[name] = JSON.stringify(value); } };
  const context = { repo: { owner: 'owner', repo: 'repo' }, runId: 1, sha, eventName: 'merge_group' };
  await new AsyncFunction('github', 'context', 'core', 'process', 'require', job.script)(
    github, context, core, { env }, () => capacity);
  return outputs;
}

// The retry jobs a merge group has started so far, and the job results.
async function replay(api, cancelled = false) {
  const state = new Map();
  const started = new Set();
  for (let progressed = true; progressed;) {
    progressed = false;
    for (const job of jobs) {
      if (job.id === 'macos_check' || state.has(job.id) || !job.needs.every(id => state.has(id))) continue;
      let ended = { result: 'success', outputs: {} };
      // Retry conditions use JS-compatible comparisons and short-circuit operators.
      const enabled = !job.id.includes('_retry') || new Function(
        'needs', 'github', 'inputs', 'cancelled', `return ${job.condition}`,
      )(Object.fromEntries(state), { event_name: 'merge_group' }, { queue_docs_only: false }, () => cancelled);
      if (!enabled) {
        ended.result = 'skipped';
      } else if (partitionJobs.includes(job)) {
        const planned = /needs\.(\w+)\.outputs/.exec(job.matrix);
        const partitions = JSON.parse(planned ? state.get(planned[1]).outputs.retry_partitions ?? '[]' : job.matrix);
        const names = partitions.map(partition => `full_validation / ${job.name.replace('${{ matrix.partition }}', partition)}`);
        if (planned) names.forEach(name => started.add(name.replace('full_validation / ', '')));
        const ran = names.map(name => api.find(row => row.name === name));
        if (ran.some(row => row?.status !== 'completed')) continue;
        // GitHub exposes an unacquired matrix job as abandoned in needs, cancelled in the API.
        ended.result = !ran.length ? 'skipped'
          : ran.every(row => row.conclusion === 'success') ? 'success'
          : ran.some(row => row.conclusion === 'failure') ? 'failure' : 'abandoned';
      } else if (job.script) {
        ended.outputs = await runScript(job, api, state);
      }
      state.set(job.id, ended);
      progressed = true;
    }
  }
  const verdict = () => runScript(jobs.find(job => job.id === 'macos_check'), api, state);
  return { started: [...started].sort(), verdict };
}

for (const [missed, other] of [[1, 2], [2, 1]]) {
  test(`partition ${missed} is retried while partition ${other} still runs`, async () => {
    const { started } = await replay([attempt(missed, 0, 'missed'), attempt(other, 0, 'running')]);
    assert.deepEqual(started, [`test_macos_partition_retry (${missed}/2)`]);
  });

  test(`later waves of partition ${missed} do not wait for partition ${other}`, async () => {
    const { started } = await replay([
      attempt(missed, 0, 'missed'), attempt(missed, 1, 'missed'), attempt(missed, 2, 'missed'),
      attempt(other, 0, 'running'),
    ]);
    assert.deepEqual(started, ['_retry', '_retry2', '_retry3']
      .map(suffix => `test_macos_partition${suffix} (${missed}/2)`));
  });
}

test('a cancelled run starts no retry even with confirmed capacity misses', async () => {
  const { started } = await replay([attempt(1, 0, 'missed'), attempt(2, 0, 'missed')], true);
  assert.deepEqual(started, []);
});

test('a real failure beside a missed runner fails the run and is not retried', async () => {
  const { started, verdict } = await replay([
    attempt(1, 0, 'missed'), attempt(2, 0, 'failure'), attempt(1, 1, 'success'),
  ]);
  assert.deepEqual(started.filter(name => name.endsWith('(2/2)')), []);
  await assert.rejects(verdict(), /Required macOS validation did not succeed/);
});

test('the macOS verdict passes when each partition recovered in its own wave', async () => {
  const { verdict } = await replay([
    attempt(1, 0, 'missed'), attempt(1, 1, 'missed'), attempt(1, 2, 'success'),
    attempt(2, 0, 'missed'), attempt(2, 1, 'success'),
  ]);
  await assert.doesNotReject(verdict());
});
