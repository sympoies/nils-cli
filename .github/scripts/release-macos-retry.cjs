'use strict';

const builds = ['Build (aarch64-apple-darwin)', 'Build (aarch64-apple-darwin) retry 1', 'Build (aarch64-apple-darwin) retry 2'];
const acquisitionFailure = 'The job was not acquired by Runner of type hosted even after multiple attempts';
const recovery = 'Check the release assets first. If unpublished, use authorized recovery for the existing tag.';

async function currentJobs({ github, context, attempt }) {
  const jobs = await github.paginate(github.rest.actions.listJobsForWorkflowRunAttempt, {
    ...context.repo, run_id: context.runId, attempt_number: attempt, per_page: 100,
  });
  return jobs.filter(job => job.run_id === context.runId &&
    job.run_attempt === attempt && job.head_sha === context.sha);
}

async function capacityMiss({ github, context }, job) {
  if (job.conclusion !== 'cancelled' || job.runner_id !== 0 || job.runner_name !== '' ||
      !Array.isArray(job.steps) || job.steps.length !== 0) return false;
  const check = /\/check-runs\/(\d+)$/.exec(job.check_run_url || '');
  if (!check) return false;
  const annotations = await github.paginate(github.rest.checks.listAnnotations, {
    ...context.repo, check_run_id: Number(check[1]), per_page: 100,
  });
  return annotations.some(item => item.annotation_level === 'failure' && item.message === acquisitionFailure);
}

function queueTime(job) {
  // On an unassigned cancellation GitHub sets started_at to created_at.
  const end = job.runner_id === 0 ? job.completed_at : job.started_at;
  const ms = Date.parse(end) - Date.parse(job.created_at);
  return Number.isFinite(ms) && ms >= 0 ? `${Math.round(ms / 1000)}s` : 'unknown';
}

async function reportAttempt(input) {
  const { core, number, result, deadline, now = Date.now } = input;
  let wait = 'unknown';
  let reason = 'missing or ambiguous job evidence';
  let decision = 'stop';
  try {
    const matches = (await currentJobs(input)).filter(job => job.name === builds[number - 1]);
    const job = matches.length === 1 && matches[0];
    if (job && job.status === 'completed' && job.labels?.length === 1 && job.labels[0] === 'macos-15') {
      wait = queueTime(job);
      if (result === 'success' && job.conclusion === 'success' && job.runner_id > 0) {
        if (Date.parse(job.started_at) < deadline) {
          decision = 'built';
          reason = 'built and uploaded';
        } else {
          reason = 'acquisition deadline missed or start time unavailable. ' + recovery;
        }
      } else if (await capacityMiss(input, job)) {
        // GitHub can report an unacquired job as abandoned in needs and cancelled in the jobs API.
        reason = 'no hosted runner available';
        if (number < builds.length && now() < deadline) {
          decision = 'retry';
        } else {
          reason += '. Attempt or wait limit reached. ' + recovery;
        }
      } else if (result === 'failure') {
        reason = 'build failed';
      } else {
        reason = 'no confirmed hosted acquisition miss';
      }
    }
  } catch {
    reason = 'unable to read job or check evidence';
  }
  const line = `Mac attempt ${number}/3 | queue ${wait} | ${result} | ${reason} | ${decision}`;
  await core.summary.addRaw(line + '\n').write();
  return decision;
}

// A job timeout starts on the runner. Decide the queue deadline independently,
// even when the hosted job is still waiting and cannot execute its first step.
async function waitForRunner(input) {
  const { deadline, core, now = Date.now, sleep = ms => new Promise(resolve => setTimeout(resolve, ms)) } = input;
  if (!Number.isFinite(deadline)) throw new Error('Missing Mac acquisition deadline');
  let failures = 0;
  // Sample once at expiry too. The runner can start between the final two
  // polls, and its API start time, not the observer's clock, decides admission.
  for (;;) {
    let jobs = [];
    try {
      jobs = await currentJobs(input);
      failures = 0;
    } catch (error) {
      if (++failures >= 3) throw error;
    }
    const attempts = jobs.filter(job => builds.includes(job.name));
    if (attempts.some(job => job.runner_id > 0 && Date.parse(job.started_at) < deadline)) return;
    // The reports own the final verdict, including failures and unused slots.
    if (attempts.some(job => job.status === 'completed' &&
        (job.name === builds.at(-1) || job.conclusion !== 'cancelled'))) return;
    if (jobs.some(job => job.name === 'macos_report3' && job.conclusion === 'skipped')) return;
    const remaining = deadline - now();
    if (remaining <= 0) break;
    await sleep(Math.min(60000, remaining));
  }
  const message = 'No hosted runner confirmed within 50 minutes. ' + recovery;
  await core.summary.addRaw(message + '\n').write();
  throw new Error(message);
}

module.exports = { reportAttempt, waitForRunner };
