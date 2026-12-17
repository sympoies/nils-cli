'use strict';

// GitHub's acquisition failure is a cancellation, not an execution timeout. The
// annotation text comes from GitHub and names the runner type.
const NOT_ACQUIRED = /^The job was not acquired by Runner of type (?:self-)?hosted even after multiple attempts$/;

// Provider set-up errors a runner emits before any user step runs when an
// action-manifest download is corrupt (issue #4020). The message names the
// failing action, so entries are anchored full-message matches, never
// substring searches: a user-step failure that merely mentions one of these
// strings must not be retried. Extend only with provider messages observed
// in evidence.
const SETUP_ERROR_ANNOTATIONS = Object.freeze([
  /^Failed to load [^\s]+\/action\.yml$/,
]);

const SETUP_STEP = 'Set up job';

// A merge group is the only event where a transient miss ejects the other queued
// pull requests, so it alone gets extra retry waves (_retry, _retry2, _retry3).
const MERGE_GROUP_RETRIES = 3;
const retryBudget = context => (context.eventName === 'merge_group' ? MERGE_GROUP_RETRIES : 1);
const waveSuffix = wave => (wave === 0 ? '' : wave === 1 ? '_retry' : `_retry${wave}`);
// The wave-1 plan keeps its original job name; later plans carry the wave number.
const planSuffix = wave => (wave > 1 ? String(wave) : '');

function requiredMacosJob(job) {
  return /(?:^| \/ )(?:macos_clippy(?:_retry\d*)?|test_macos_partition(?:_retry\d*)? \([12]\/2\))$/.test(job.name || '');
}

function unassignedMacosJob(job) {
  return requiredMacosJob(job) &&
    job.conclusion === 'cancelled' && Array.isArray(job.steps) && job.steps.length === 0 &&
    job.runner_id === 0 && job.runner_name === '' &&
    job.labels?.some(label => ['macos-15', 'self-hosted'].includes(label));
}

// The set-up step is the only failed step and no user step ran: every other
// step must be skipped or still queued. A job that failed while the runner
// resolved a corrupt action manifest carries just this step (evidence: merge
// group run 45405365649).
function setupFailureSteps(steps) {
  if (!Array.isArray(steps)) return false;
  const failed = steps.filter(step => step.conclusion === 'failure');
  if (failed.length !== 1 || failed[0].name !== SETUP_STEP) return false;
  return steps.every(step => step.name === SETUP_STEP || step.conclusion === 'skipped' ||
    step.status === 'queued' || step.status === 'waiting');
}

function setupErrorAnnotation(job) {
  return job.annotations?.find(annotation =>
    annotation.annotation_level === 'failure' &&
    SETUP_ERROR_ANNOTATIONS.some(pattern => pattern.test(annotation.message)));
}

function setupFailureMiss(job) {
  return requiredMacosJob(job) && job.conclusion === 'failure' &&
    setupFailureSteps(job.steps) &&
    job.labels?.some(label => ['macos-15', 'self-hosted'].includes(label)) &&
    setupErrorAnnotation(job) !== undefined;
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
  const detail = failed.map(job => `${job.name}: ${setupErrorAnnotation(job).message}`);
  return `provider set-up error (allowlisted): ${detail.join('; ')}`;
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

async function reportMacosCapacity({ github, context, core, runner, clippy, partitions, retriesUsed = 0, allowRetry = true }) {
  const suffix = waveSuffix(retriesUsed);
  const budget = retryBudget(context);
  const clippyName = `macos_clippy${suffix}`;
  const partitionName = partition => `test_macos_partition${suffix} (${partition}/2)`;
  const expected = partitions.map(partition => [partitionName(partition), onSelectedRunner(partition, retriesUsed)]);
  if (clippy) expected.push([clippyName, retriesUsed % 2 === 1]);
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
  core.setOutput('retry_clippy', retry && missed(clippyName));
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

async function requireMacosValidation({ github, context, core, runner, needs, partitionsRequired }) {
  const checkClippy = context.eventName === 'merge_group';
  const clippyMiss = checkClippy && needs.macos_clippy.result !== 'success';
  const partitionMiss = partitionsRequired && needs.test_macos_partition.result !== 'success';
  if (!clippyMiss && !partitionMiss) return;

  // Each plan certified, from the API, that the previous wave only missed capacity or hit an
  // allowlisted set-up error, and scheduled the still-missing jobs. The last plan that ran owns
  // the final wave; a plan that scheduled nothing means a real failure or an exhausted budget.
  const planOf = wave => needs[`macos_retry_plan${planSuffix(wave)}`];
  let last = 0;
  while (last < retryBudget(context) && ![undefined, 'skipped'].includes(planOf(last + 1)?.result)) last += 1;
  if (last === 0) throw new Error('Required macOS validation did not succeed');
  const plan = planOf(last);
  const suffix = planSuffix(last);
  const clippy = plan.outputs.retry_clippy === 'true';
  const partitions = JSON.parse(plan.outputs.retry_partitions || '[]');
  const planned = last === 1
    ? clippy === clippyMiss && (partitions.length > 0) === partitionMiss
    : clippy || partitions.length > 0;
  if (plan.result === 'success' && planned) {
    const passed = await reportMacosCapacity({
      github, context, core, runner, clippy, partitions, retriesUsed: last, allowRetry: false,
    });
    if (passed && (!clippy || needs[`macos_clippy_retry${suffix}`].result === 'success') &&
        (!partitions.length || needs[`test_macos_partition_retry${suffix}`].result === 'success')) return;
  }
  throw new Error('Required macOS validation did not succeed');
}

module.exports = { capacityReason, setupErrorReason, reportMacosCapacity, requireMacosValidation };
