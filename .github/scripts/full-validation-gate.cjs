'use strict';

const { setupFailureSteps } = require('./macos-runner-capacity.cjs');

const SHA = /^[0-9a-f]{40}$/;
const REQUIRED = Object.freeze(['test', 'test_macos', 'coverage', 'test_containment', 'cargo_deny', 'macos_check']);

function requireFullValidation({ expected, actual, needs, isolationGuard = false, macosPartitionsOnly = false }) {
  if (!SHA.test(expected || '') || actual !== expected) {
    throw new Error('Full validation commit does not match the requested commit');
  }
  const required = macosPartitionsOnly ? ['macos_check'] : [...REQUIRED];
  if (isolationGuard) required.push('isolation_guard');
  const failed = required.filter(name => needs?.[name]?.result !== 'success');
  if (failed.length) {
    throw new Error(`Full validation did not succeed: ${failed.join(', ')}`);
  }
  return true;
}

function exactRun({ context, attempt }) {
  const { runId, sha } = context;
  if (!SHA.test(sha || '') || !Number.isSafeInteger(runId) || runId < 1 ||
      !Number.isSafeInteger(attempt) || attempt < 1) {
    throw new Error('Full validation needs an exact run attempt and commit');
  }
  return { runId, sha };
}

// A capacity cancellation can leave the final gate successful while its output
// is empty in the calling workflow. Read the final job from this attempt.
async function attemptJobs({ github, context, attempt }) {
  const { runId } = exactRun({ context, attempt });
  return github.paginate(github.rest.actions.listJobsForWorkflowRunAttempt, {
    ...context.repo, run_id: runId, attempt_number: attempt, per_page: 100,
  });
}

function finalGates(jobs) {
  return jobs.filter(job => job.name === 'full_validation / gate');
}

function validationJobs(jobs) {
  return jobs.filter(job => job.name.startsWith('full_validation / '));
}

// A job that failed for more than its set-up step is never retried, so the gate
// is already lost. A set-up failure alone may still get a retry.
function lostJobs(jobs) {
  return validationJobs(jobs).filter(job => job.conclusion === 'failure' && !setupFailureSteps(job.steps));
}

function budgetError(jobs, state) {
  const pending = validationJobs(jobs).filter(job => job.status !== 'completed')
    .map(job => `${job.name} (${job.status})`).join(', ');
  return new Error(`Full validation did not finish within the wait budget (final gate: ${state}). ` +
    `No test failed. Still waiting or running: ${pending || 'no full validation job'}`);
}

function verifyGate(gates, { context, attempt }) {
  const { runId, sha } = exactRun({ context, attempt });
  const [gate] = gates;
  if (gates.length !== 1 || gate.run_id !== runId || gate.run_attempt !== attempt ||
      gate.head_sha !== sha || gate.status !== 'completed' || gate.conclusion !== 'success') {
    const state = gates.length === 1 ? `${gate.status}/${gate.conclusion ?? 'none'}` : `${gates.length} matching jobs`;
    throw new Error(`Full validation did not succeed for the exact run attempt and commit (final gate: ${state})`);
  }
  return gate.head_sha;
}

async function requireValidatedCommit({ github, context, attempt }) {
  const gates = finalGates(await attemptJobs({ github, context, attempt }));
  return verifyGate(gates, { context, attempt });
}

// Linux validation runs beside full validation on a merge group, so the final
// gate may still be running. Poll until it completes or `deadlineMs` (an
// absolute time) passes, then apply the same exact-commit check; an unfinished
// or absent gate still fails. A job that failed its own work ends the wait at
// once. A few consecutive API errors are retried, since one transient failure
// must not drop a queue entry; a persistent one fails.
async function waitForValidatedCommit({
  github, context, attempt, deadlineMs, intervalMs = 60000, maxApiFailures = 3,
  sleep = ms => new Promise(resolve => setTimeout(resolve, ms)), now = Date.now,
}) {
  exactRun({ context, attempt });
  if (!Number.isFinite(deadlineMs)) throw new Error('Full validation wait needs a deadline');
  let failures = 0;
  for (;;) {
    let jobs;
    try {
      jobs = await attemptJobs({ github, context, attempt });
      failures = 0;
    } catch (error) {
      if (++failures >= maxApiFailures) throw error;
    }
    if (jobs) {
      const gates = finalGates(jobs);
      const pending = gates.length === 0 || (gates.length === 1 && gates[0].status !== 'completed');
      if (!pending) return verifyGate(gates, { context, attempt });
      const lost = lostJobs(jobs);
      if (lost.length) {
        throw new Error(`Full validation job failed: ${lost.map(job => job.name).join(', ')}`);
      }
      if (now() >= deadlineMs) throw budgetError(jobs, gates.length === 1 ? gates[0].status : 'absent');
    } else if (now() >= deadlineMs) {
      throw new Error('Full validation gate could not be read before the wait budget ended');
    }
    // The last poll lands exactly on the deadline, so the tolerated time is not rounded down.
    await sleep(Math.min(intervalMs, deadlineMs - now()));
  }
}

module.exports = { requireFullValidation, requireValidatedCommit, waitForValidatedCommit };
