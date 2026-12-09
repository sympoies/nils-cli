'use strict';

// GitHub's acquisition failure is a cancellation, not an execution timeout. The
// annotation text comes from GitHub and names the runner type.
const NOT_ACQUIRED = /^The job was not acquired by Runner of type (?:self-)?hosted even after multiple attempts$/;

function unassignedMacosJob(job) {
  return /(?:^| \/ )(?:macos_clippy(?:_retry)?|test_macos_partition(?:_retry)? \([12]\/2\))$/.test(job.name || '') &&
    job.conclusion === 'cancelled' && Array.isArray(job.steps) && job.steps.length === 0 &&
    job.runner_id === 0 && job.runner_name === '' &&
    job.labels?.some(label => ['macos-latest', 'macos-15', 'self-hosted'].includes(label));
}

function capacityReason(jobs = []) {
  const missed = jobs.filter(capacityMiss);
  if (!missed.length) return '';
  const type = missed.some(job => job.labels.includes('self-hosted')) ? 'self-hosted' : 'hosted';
  return `${type} runner capacity (not acquired): ${missed.map(job => job.name).join(', ')}`;
}

function capacityMiss(job) {
  return unassignedMacosJob(job) && job.annotations?.some(annotation =>
    annotation.annotation_level === 'failure' && NOT_ACQUIRED.test(annotation.message));
}

async function collectMacosJobs({ github, context, expected, runner }) {
  // `runner` is the NILS_MACOS_RUNNER JSON value; unset keeps each hosted label.
  const selected = runner ? [].concat(JSON.parse(runner)) : undefined;
  // Scope to this attempt so a recovered job cannot inherit an older capacity failure.
  const jobs = await github.paginate(github.rest.actions.listJobsForWorkflowRunAttempt, {
    ...context.repo, run_id: context.runId, attempt_number: Number(process.env.GITHUB_RUN_ATTEMPT),
    per_page: 100,
  });
  const candidates = [];
  for (const [name, label] of expected) {
    const matches = jobs.filter(job => job.name === `full_validation / ${name}`);
    const job = matches.length === 1 ? matches[0] : undefined;
    if (job?.status !== 'completed' || job.head_sha !== context.sha ||
        !(selected || [label]).every(required => job.labels?.includes(required))) {
      candidates.push({ name });
      continue;
    }
    const check = /\/check-runs\/(\d+)$/.exec(job.check_run_url || '');
    const annotations = check && unassignedMacosJob(job) ? await github.paginate(github.rest.checks.listAnnotations, {
      ...context.repo, check_run_id: Number(check[1]), per_page: 100,
    }) : [];
    candidates.push({ ...job, annotations });
  }
  return candidates;
}

async function reportMacosCapacity({ github, context, core, runner, clippy, partitions, retriesUsed = 0, allowRetry = true }) {
  const suffix = retriesUsed === 0 ? '' : '_retry';
  const clippyName = `macos_clippy${suffix}`;
  const partitionName = partition => `test_macos_partition${suffix} (${partition}/2)`;
  const expected = partitions.map(partition => [partitionName(partition), 'macos-15']);
  if (clippy) expected.push([clippyName, 'macos-latest']);
  if (!expected.length) throw new Error('Missing required macOS jobs');

  const jobs = await collectMacosJobs({ github, context, expected, runner });
  const failed = jobs.filter(job => job.conclusion !== 'success');
  const capacity = failed.filter(capacityMiss);
  const reason = capacityReason(capacity);
  const capacityOnly = capacity.length > 0 && capacity.length === failed.length;
  const retry = allowRetry && retriesUsed === 0 && capacityOnly;
  const missed = name => capacity.some(job => job.name === `full_validation / ${name}`);
  core.setOutput('retry_clippy', retry && missed(clippyName));
  core.setOutput('retry_partitions', retry ? partitions.filter(partition => missed(partitionName(partition))) : []);

  let outcome = 'Required macOS jobs passed.';
  if (retry) {
    outcome = `${reason}. Retrying the unacquired jobs.`;
  } else if (failed.length) {
    const failure = capacityOnly && retriesUsed > 0
      ? 'capacity, retries exhausted'
      : 'required macOS jobs did not pass';
    outcome = reason ? `${failure}. ${reason}.` : `${failure}.`;
    core.error(outcome);
  }
  await core.summary.addRaw(`macOS runner acquisition limit: 1 retry. ${outcome}\n`).write();
  return failed.length === 0;
}

async function requireMacosValidation({ github, context, core, runner, needs, partitionsRequired }) {
  const checkClippy = context.eventName === 'merge_group';
  const clippyMiss = checkClippy && needs.macos_clippy.result !== 'success';
  const partitionMiss = partitionsRequired && needs.test_macos_partition.result !== 'success';
  if (!clippyMiss && !partitionMiss) return;

  const plan = needs.macos_retry_plan;
  const clippy = plan.outputs.retry_clippy === 'true';
  const partitions = JSON.parse(plan.outputs.retry_partitions || '[]');
  if (plan.result === 'success' && clippy === clippyMiss && (partitions.length > 0) === partitionMiss) {
    const passed = await reportMacosCapacity({ github, context, core, runner, clippy, partitions, retriesUsed: 1 });
    if (passed && (!clippy || needs.macos_clippy_retry.result === 'success') &&
        (!partitions.length || needs.test_macos_partition_retry.result === 'success')) return;
  }
  throw new Error('Required macOS validation did not succeed');
}

module.exports = { capacityReason, reportMacosCapacity, requireMacosValidation };
