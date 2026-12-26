'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { spawnSync } = require('node:child_process');
const { reportAttempt, waitForRunner } = require('../../../.github/scripts/release-macos-retry.cjs');
const workflow = readFileSync('.github/workflows/release.yml', 'utf8');
const jobs = Object.fromEntries([...workflow.matchAll(/^  (\w+):\n((?:    .*\n|\n)+)/gm)]
  .map(([, id, body]) => [id, body]));
const context = { repo: { owner: 'example', repo: 'cli' }, runId: 42, sha: 'a'.repeat(40) };
const deadline = Date.parse('2026-12-24T05:39:42Z');
const missed = 'The job was not acquired by Runner of type hosted even after multiple attempts';
const capacity = { annotation_level: 'failure', message: missed };
const names = ['Build (aarch64-apple-darwin)', 'Build (aarch64-apple-darwin) retry 1', 'Build (aarch64-apple-darwin) retry 2'];

// Sanitize the job shape from release run 51504495563. Even a miss has started_at.
function job(index, conclusion) {
  const created = deadline - (50 - 16 * index) * 60000;
  const assigned = conclusion !== 'cancelled';
  return {
    name: names[index], status: 'completed', conclusion, labels: ['macos-15'],
    run_id: 42, run_attempt: 2, head_sha: context.sha, check_run_url: 'https://api.github.com/repos/example/cli/check-runs/72',
    runner_id: assigned ? 9 : 0, runner_name: assigned ? 'hosted' : '', steps: assigned ? [{ name: 'Set up job' }] : [],
    created_at: new Date(created).toISOString(), started_at: new Date(created + (assigned ? 303000 : 0)).toISOString(),
    completed_at: new Date(created + 900000).toISOString(),
  };
}

function fixture(records, annotations = [capacity]) {
  const summaries = [];
  const github = {
    rest: { actions: { listJobsForWorkflowRunAttempt() {} }, checks: { listAnnotations() {} } },
    async paginate(method, args) {
      if (method === this.rest.actions.listJobsForWorkflowRunAttempt) {
        assert.deepEqual(args, { ...context.repo, run_id: 42, attempt_number: 2, per_page: 100 });
        return records;
      }
      assert.equal(method, this.rest.checks.listAnnotations);
      assert.deepEqual(args, { ...context.repo, check_run_id: 72, per_page: 100 });
      return annotations;
    },
  };
  const core = { summary: { addRaw(line) { summaries.push(line); return this; }, async write() {} } };
  return { github, context, core, summaries, attempt: 2, deadline, now: () => deadline - 60000 };
}

// Execute the workflow's actual verdict, including the empty outputs from skipped jobs.
function passes(decisions) {
  const script = jobs.macos_gate.split('        run: |\n')[1];
  const [FIRST = '', SECOND = '', THIRD = ''] = decisions;
  return spawnSync('bash', ['-c', script], { env: { FIRST, SECOND, THIRD } }).status === 0;
}

async function replay(results) {
  const records = [];
  const input = fixture(records);
  const decisions = [];
  for (const id of ['build_macos', 'build_macos_retry', 'build_macos_retry2']) {
    const index = records.length;
    const result = results[index];
    const name = jobs[id].match(/^    name: (.+)$/m)[1].replace('${{ matrix.target }}', 'aarch64-apple-darwin');
    // An unacquired matrix job reports abandoned in needs but cancelled in the jobs API.
    records.push({ ...job(index, result === 'abandoned' ? 'cancelled' : result), name });
    const decision = await reportAttempt({ ...input, number: index + 1, result });
    decisions.push(decision);
    if (decision !== 'retry') break;
  }
  return { tries: records.length, report: input.summaries.join('\n'), publish: passes(decisions) };
}

test('a hosted acquisition miss then success builds the Mac twice', async () => {
  const { tries, report, publish } = await replay(['abandoned', 'success']);
  assert.equal(tries, 2);
  assert.equal(publish, true);
  assert.match(report, /1.*900s.*abandoned.*no hosted runner/i);
  assert.match(report, /2.*303s.*success.*built/i);
});

test('a first success stops after one build', async () => {
  const { tries, report, publish } = await replay(['success', 'success']);
  assert.equal(tries, 1);
  assert.equal(publish, true);
  assert.match(report, /1.*303s.*success.*built/i);
});

test('three misses exhaust capacity and give recovery instructions', async () => {
  const { tries, report, publish } = await replay(['abandoned', 'abandoned', 'abandoned', 'success']);
  assert.equal(tries, 3);
  assert.equal(publish, false);
  assert.match(report, /3.*900s.*abandoned.*no hosted runner/i);
  assert.match(report, /authorized.*existing tag/i);
});

test('a real build failure ends the chain', async () => {
  const { tries, report, publish } = await replay(['failure', 'success']);
  assert.equal(tries, 1);
  assert.equal(publish, false);
  assert.match(report, /failure.*build/i);
});

test('a manual cancellation cannot authorize another build', async () => {
  const input = fixture([job(0, 'cancelled')], [{ ...capacity, message: 'The operation was cancelled.' }]);
  assert.equal(await reportAttempt({ ...input, number: 1, result: 'cancelled' }), 'stop');
});

test('a successful job record alone cannot authorize publication', async () => {
  const input = fixture([job(0, 'success')]);
  assert.equal(await reportAttempt({ ...input, number: 1, result: 'failure' }), 'stop');
});

test('only one confirmed hosted acquisition miss is retryable', async () => {
  const cancelled = job(0, 'cancelled');
  for (const patch of [
    { runner_name: 'assigned' }, { runner_id: 1 }, { steps: [{ name: 'Set up job' }] },
    { steps: null }, { labels: ['self-hosted'] }, { run_id: 41 }, { run_attempt: 1 },
    { status: 'queued' }, { head_sha: 'other' }, { name: names[1] }, { check_run_url: null },
    { conclusion: 'failure' }, { conclusion: 'timed_out' },
  ]) {
    const input = fixture([{ ...cancelled, ...patch }]);
    assert.equal(await reportAttempt({ ...input, number: 1, result: 'abandoned' }), 'stop', JSON.stringify(patch));
  }
  for (const input of [
    fixture([]), fixture([cancelled, cancelled]), fixture([cancelled], []),
    fixture([cancelled], [{ ...capacity, annotation_level: 'notice' }]),
    fixture([cancelled], [{ ...capacity, message: missed.replace('hosted', 'self-hosted') }]),
    fixture([cancelled], [{ ...capacity, message: 'Due to capacity constraints, expect longer queues.' }]),
    fixture([cancelled], [{ ...capacity, message: missed + ' (unverified)' }]),
    { ...fixture([cancelled]), now: () => deadline },
    { ...fixture([cancelled]), github: { paginate() { throw new Error('unavailable'); } } },
  ]) {
    assert.equal(await reportAttempt({ ...input, number: 1, result: 'abandoned' }), 'stop');
  }
});

test('publication refuses missing, failed and conflicting reports', async () => {
  for (const decisions of [[], ['stop'], ['retry'], ['built', 'built'], ['', 'built'],
    ['retry', 'stop'], ['retry', 'retry', 'stop'], ['retry', '', 'built']]) {
    assert.equal(passes(decisions), false, decisions.join(':'));
  }
  assert.equal((await replay(['abandoned', 'abandoned', 'success'])).publish, true);
  assert.equal((await replay(['abandoned', 'failure', 'success'])).publish, false);
});

function watcher(reads, remaining = 10 * 60000) {
  const input = fixture([]);
  let time = deadline - remaining;
  input.now = () => time;
  input.sleep = async ms => { time += ms; };
  input.github.paginate = async () => {
    const jobs = reads.shift();
    if (!jobs) throw new Error('502 Bad Gateway');
    return jobs;
  };
  return input;
}

test('the watcher resets consecutive read errors after a successful poll', async () => {
  const reads = [null, null, [], null, [job(0, 'success')]];
  await assert.doesNotReject(waitForRunner(watcher(reads)));
  assert.equal(reads.length, 0);
});

test('the watcher fails on the third consecutive read error', async () => {
  const input = watcher([null, null, null, [job(0, 'success')]]);
  await assert.rejects(waitForRunner(input), /502 Bad Gateway/);
  assert.equal(input.now(), deadline - 8 * 60000);
});

test('read errors cannot extend the acquisition deadline', async () => {
  const input = watcher([null, null, [job(0, 'success')]], 30000);
  await assert.rejects(waitForRunner(input), /50 minutes/);
  assert.equal(input.now(), deadline);
});

test('the watcher expires while queued and a late success cannot publish', async () => {
  const pending = { ...job(0, 'cancelled'), status: 'queued', conclusion: null };
  const input = fixture([pending]);
  let time = deadline - 90001;
  const sleeps = [];
  const sleep = async ms => { sleeps.push(ms); time += ms; };
  await assert.rejects(waitForRunner({ ...input, now: () => time, sleep }), /50 minutes/);
  assert.deepEqual(sleeps, [60000, 30001]);
  assert.match(input.summaries.join(''), /no hosted runner.*existing tag/i);
  const late = { ...job(0, 'success'), started_at: new Date(deadline).toISOString() };
  assert.equal(await reportAttempt({ ...fixture([late]), number: 1, result: 'success' }), 'stop');
});

test('acquisition before expiry leaves time to finish an assigned build', async () => {
  const build = { ...job(1, 'success'), status: 'in_progress', conclusion: null };
  const input = fixture([job(0, 'cancelled'), build]);
  await waitForRunner({ ...input, sleep: assert.fail });
  Object.assign(build, { status: 'completed', conclusion: 'success', completed_at: new Date(deadline + 1000).toISOString() });
  assert.equal(await reportAttempt({ ...input, number: 2, result: 'success', now: () => deadline + 1000 }), 'built');
});

test('a runner assigned in the last second remains eligible at the final poll', async () => {
  const jobs = [{ ...job(2, 'cancelled'), status: 'queued', conclusion: null }];
  const input = fixture(jobs);
  let time = deadline - 30000;
  await waitForRunner({ ...input, now: () => time, sleep: async ms => {
    time += ms;
    jobs[0] = { ...job(2, 'success'), started_at: new Date(deadline - 1000).toISOString() };
  } });
  assert.equal(time, deadline);
  assert.equal(await reportAttempt({ ...input, number: 3, result: 'success', now: () => deadline + 60000 }), 'built');
});
