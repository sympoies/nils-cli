'use strict';

// GitHub's acquisition failure is a cancellation, not an execution timeout. The
// annotation text comes from GitHub and names the runner type.
const NOT_ACQUIRED = /^The job was not acquired by Runner of type (?:self-)?hosted even after multiple attempts$/;

// Set-up errors a runner emits before any user step runs. Each entry is an
// anchored full-message match, never a substring search: a user-step failure
// that merely mentions one of these strings must not be retried. Each entry
// also names the labels a job must carry, so an annotation only a self-hosted
// seat can emit is never retried on a hosted runner. Extend only with
// messages observed in evidence.
const SETUP_ERRORS = Object.freeze([
  // Issue #4020: a corrupt action-manifest download fails the set-up step;
  // the message names the failing action.
  {
    labels: ['macos-15', 'self-hosted'],
    pattern: /^Failed to load [^\s]+\/action\.yml$/,
    reason: 'provider set-up error (allowlisted)',
  },
  // Issue #4913: the seat's job-started hook refuses a job whose available
  // memory is below the admission floor. The runner logs the refusal and
  // exits 78, which surfaces as the exit-code annotation below.
  {
    labels: ['self-hosted'],
    pattern: /^Process completed with exit code 78\.$/,
    reason: 'runner admission rejection (exit 78)',
  },
]);

// The runner's set-up steps: `Set up job` is where a corrupt action manifest
// fails (#4020); `Set up runner` is the runner-injected step where a
// self-hosted seat's job-started hook runs (#4913).
const SETUP_STEPS = Object.freeze(['Set up job', 'Set up runner']);

// Steps that are not user work: the runner's own post steps and the
// workflow's always() cleanup/report steps may complete on their own after
// the set-up step failed (evidence: the admission refusals in merge-group
// runs 50253603886 and 50261490589). Any other step that ran means a user
// step ran, and the miss is not transient.
const POST_SETUP_STEPS = Object.freeze([
  'Cleanup coverage outputs (avoid bloating cache)',
  'Locate JUnit report',
  'Complete runner',
  'Complete job',
]);

// A merge group is the only event where a transient miss ejects the other queued
// pull requests, so it alone gets extra retry waves (_retry, _retry2, _retry3).
const MERGE_GROUP_RETRIES = 3;
const retryBudget = context => (context.eventName === 'merge_group' ? MERGE_GROUP_RETRIES : 1);
const waveSuffix = wave => (wave === 0 ? '' : wave === 1 ? '_retry' : `_retry${wave}`);
// The wave-1 plan job has no wave number; later plans carry it.
const planSuffix = wave => (wave > 1 ? String(wave) : '');

function requiredMacosJob(job) {
  return /(?:^| \/ )test_macos_partition(?:_retry\d*)? \([12]\/2\)$/.test(job.name || '');
}

function unassignedMacosJob(job) {
  return requiredMacosJob(job) &&
    job.conclusion === 'cancelled' && Array.isArray(job.steps) && job.steps.length === 0 &&
    job.runner_id === 0 && job.runner_name === '' &&
    job.labels?.some(label => ['macos-15', 'self-hosted'].includes(label));
}

// The set-up step is the only failed step and no user step ran: every other
// step must be skipped or still queued, or be a step that is not user work.
// A job that failed while the runner resolved a corrupt action manifest
// carries just the set-up step (evidence: merge group run 45405365649); a
// job the seat's hook refused carries the skipped user steps plus the
// post-set-up steps (evidence: merge group runs 50253603886 and 50261490589).
function setupFailureSteps(steps) {
  if (!Array.isArray(steps)) return false;
  const failed = steps.filter(step => step.conclusion === 'failure');
  if (failed.length !== 1 || !SETUP_STEPS.includes(failed[0].name)) return false;
  return steps.every(step => SETUP_STEPS.includes(step.name) || POST_SETUP_STEPS.includes(step.name) ||
    step.conclusion === 'skipped' || step.status === 'queued' || step.status === 'waiting');
}

// The first failure annotation matching an allowlisted set-up error whose
// labels the job carries, or undefined.
function setupErrorMatch(job) {
  for (const annotation of job.annotations ?? []) {
    if (annotation.annotation_level !== 'failure') continue;
    const entry = SETUP_ERRORS.find(candidate =>
      candidate.pattern.test(annotation.message) &&
      candidate.labels.some(label => job.labels?.includes(label)));
    if (entry) return { entry, message: annotation.message };
  }
  return undefined;
}

function setupFailureMiss(job) {
  return requiredMacosJob(job) && job.conclusion === 'failure' &&
    setupFailureSteps(job.steps) &&
    setupErrorMatch(job) !== undefined;
}

function capacityReason(jobs = []) {
  const missed = jobs.filter(capacityMiss);
  if (!missed.length) return '';
  const type = missed.some(job => job.labels.includes('self-hosted')) ? 'self-hosted' : 'hosted';
  return `${type} runner capacity (not acquired): ${missed.map(job => job.name).join(', ')}`;
}

// Names the matched set-up error so a reviewer can tell it from a capacity
// miss in the run summary.
function setupErrorReason(jobs = []) {
  const failed = jobs.filter(setupFailureMiss);
  if (!failed.length) return '';
  const detail = failed.map(job => {
    const match = setupErrorMatch(job);
    return `${match.entry.reason}: ${job.name}: ${match.message}`;
  });
  return detail.join('; ');
}

function capacityMiss(job) {
  return unassignedMacosJob(job) && job.annotations?.some(annotation =>
    annotation.annotation_level === 'failure' && NOT_ACQUIRED.test(annotation.message));
}

// Mirrors the `runs-on` of each wave in full-validation.yml: wave 0 puts test
// partition 2 on the selected runner (the self-hosted seat) and everything else
// on hosted; every retry wave moves a job to the other pool.
function onSelectedRunner(partition, wave) {
  return (partition === 2) !== (wave % 2 === 1);
}

async function collectMacosJobs({ github, context, expected, runner }) {
  // `runner` is the NILS_MACOS_RUNNER JSON value; unset keeps every job hosted.
  const selected = runner ? [].concat(JSON.parse(runner)) : undefined;
  // Scope to this attempt so a recovered job cannot inherit an older capacity failure.
  const jobs = await github.paginate(github.rest.actions.listJobsForWorkflowRunAttempt, {
    ...context.repo, run_id: context.runId, attempt_number: Number(process.env.GITHUB_RUN_ATTEMPT),
    per_page: 100,
  });
  const candidates = [];
  for (const [name, onSeat] of expected) {
    const matches = jobs.filter(job => job.name === `full_validation / ${name}`);
    const job = matches.length === 1 ? matches[0] : undefined;
    if (job?.status !== 'completed' || job.head_sha !== context.sha ||
        !(onSeat && selected ? selected : ['macos-15']).every(required => job.labels?.includes(required))) {
      candidates.push({ name });
      continue;
    }
    const check = /\/check-runs\/(\d+)$/.exec(job.check_run_url || '');
    const annotations = check && (unassignedMacosJob(job) || setupFailureSteps(job.steps))
      ? await github.paginate(github.rest.checks.listAnnotations, {
        ...context.repo, check_run_id: Number(check[1]), per_page: 100,
      })
      : [];
    candidates.push({ ...job, annotations });
  }
  return candidates;
}

async function reportMacosCapacity({ github, context, core, runner, partitions, retriesUsed = 0, allowRetry = true }) {
  const suffix = waveSuffix(retriesUsed);
  const budget = retryBudget(context);
  const partitionName = partition => `test_macos_partition${suffix} (${partition}/2)`;
  const expected = partitions.map(partition => [partitionName(partition), onSelectedRunner(partition, retriesUsed)]);
  if (!expected.length) throw new Error('Missing required macOS jobs');

  const jobs = await collectMacosJobs({ github, context, expected, runner });
  const failed = jobs.filter(job => job.conclusion !== 'success');
  const capacity = failed.filter(capacityMiss);
  const setup = failed.filter(setupFailureMiss);
  const transient = [...capacity, ...setup];
  const reason = [capacityReason(capacity), setupErrorReason(setup)].filter(Boolean).join('; ');
  const transientOnly = transient.length > 0 && transient.length === failed.length;
  const retry = allowRetry && retriesUsed < budget && transientOnly;
  const missed = name => transient.some(job => job.name === `full_validation / ${name}`);
  core.setOutput('retry_partitions', retry ? partitions.filter(partition => missed(partitionName(partition))) : []);

  let outcome = 'Required macOS jobs passed.';
  if (retry) {
    outcome = `${reason}. Retrying the affected jobs.`;
  } else if (failed.length) {
    const kinds = [];
    if (capacity.length) kinds.push('capacity');
    if (setup.length) kinds.push('set-up error');
    const failure = transientOnly && retriesUsed > 0
      ? `${kinds.join(' + ')}, retries exhausted`
      : 'required macOS jobs did not pass';
    outcome = reason ? `${failure}. ${reason}.` : `${failure}.`;
    core.error(outcome);
  }
  await core.summary.addRaw(`macOS runner retry limit: ${budget} ${budget === 1 ? 'retry' : 'retries'}. ${outcome}\n`).write();
  return failed.length === 0;
}

// Each partition has its own chain of jobs in full-validation.yml, suffixed
// `_p1` or `_p2`. Each plan certified, from the API, that the previous wave only
// missed capacity or hit an allowlisted set-up error, and scheduled the missing
// job. The last plan that ran owns the final wave; a plan that scheduled nothing
// means a real failure or an exhausted budget.
async function partitionPassed({ github, context, core, runner, needs, partition }) {
  const need = name => needs[`${name}_p${partition}`];
  if (need('test_macos_partition').result === 'success') return true;
  const planOf = wave => need(`macos_retry_plan${planSuffix(wave)}`);
  let last = 0;
  while (last < retryBudget(context) && ![undefined, 'skipped'].includes(planOf(last + 1)?.result)) last += 1;
  if (last === 0) return false;
  const plan = planOf(last);
  const partitions = JSON.parse(plan.outputs.retry_partitions || '[]');
  if (plan.result !== 'success' || partitions.length === 0) return false;
  const passed = await reportMacosCapacity({
    github, context, core, runner, partitions, retriesUsed: last, allowRetry: false,
  });
  return passed && need(`test_macos_partition_retry${planSuffix(last)}`).result === 'success';
}

async function requireMacosValidation({ github, context, core, runner, needs, partitionsRequired }) {
  if (!partitionsRequired) return;
  // Judge both partitions before failing, so the summary names every miss.
  const passed = [];
  for (const partition of [1, 2]) {
    passed.push(await partitionPassed({ github, context, core, runner, needs, partition }));
  }
  if (passed.includes(false)) throw new Error('Required macOS validation did not succeed');
}

module.exports = { capacityReason, setupErrorReason, setupFailureSteps, reportMacosCapacity, requireMacosValidation };
