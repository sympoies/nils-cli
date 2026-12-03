"use strict";
const { execFileSync } = require("node:child_process");
const { checkoutGit } = require("./devlog-fold-pr.cjs");
const { FoldBaseMoved, oid, publishReleaseFold, refreshPublishedFold } = require("./devlog-fold-release.cjs");

const READ = `query FoldAdmission($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    main: ref(qualifiedName: "refs/heads/main") { target { oid } }
    freezes: issues(first: 1, states: OPEN, labels: ["merge-freeze"]) { totalCount }
    pullRequest(number: $number) {
      id state url isDraft isCrossRepository isInMergeQueue reviewDecision
      author { __typename login } baseRefName headRefName headRefOid
      labels(first: 100) { pageInfo { hasNextPage } nodes { name } }
      mergeCommit { oid }
      mergeQueueEntry { id state pullRequest { id headRefOid } }
      lastEnqueue: timelineItems(last: 1, itemTypes: [ADDED_TO_MERGE_QUEUE_EVENT]) {
        nodes { ... on AddedToMergeQueueEvent { id actor { login } } }
      }
      queueHistory: timelineItems(last: 1, itemTypes: [ADDED_TO_MERGE_QUEUE_EVENT, REMOVED_FROM_MERGE_QUEUE_EVENT]) {
        nodes {
          __typename
          ... on AddedToMergeQueueEvent { id createdAt actor { login } }
          ... on RemovedFromMergeQueueEvent { id reason }
        }
      }
    }
  }
}`;

const candidateFields = new Set(READ.match(/[A-Za-z_]\w*/g));

function candidateReadError(error) {
  const denied = Array.isArray(error?.errors) && error.errors.find(row => row?.type === "FORBIDDEN");
  if (!denied) return new Error("GitHub GraphQL FoldAdmission failed");
  // Only render identifiers from the fixed query. The Octokit error can carry
  // partial results and request headers, so do not attach it as a cause.
  const { path } = denied;
  const known = Array.isArray(path) && path[0] === "repository" && path.length <= 8 &&
    path.every(part => candidateFields.has(part) || (Number.isSafeInteger(part) && part >= 0));
  const suffix = known ? " at " + path.slice(1).reduce((field, part) =>
    field + (typeof part === "number" ? "[]" : "." + part), "repository") : " (field path unavailable)";
  return new Error("GitHub GraphQL FoldAdmission: FORBIDDEN" + suffix);
}

const ENQUEUE = `mutation FoldEnqueue($id: ID!, $head: GitObjectID!) {
  enqueuePullRequest(input: {pullRequestId: $id, expectedHeadOid: $head}) {
    mergeQueueEntry { id state pullRequest { id headRefOid } }
  }
}`;

const requiredMinimum = ["test", "test_containment", "cargo-deny (advisories + bans)"];

function readHoldLabels(git, base) {
  const config = git("show", `${base}:.forge-cli.toml`);
  // Resolve the same repository policy as forge-cli, from the admitted base.
  const labels = JSON.parse(execFileSync("python3", ["-c", `
import json, sys, tomllib
print(json.dumps(tomllib.loads(sys.stdin.read()).get("merge", {}).get("hold_labels", [])))
`], { input: config, encoding: "utf8" }));
  if (!Array.isArray(labels) || labels.some(label => typeof label !== "string" ||
      !label.trim() || Buffer.byteLength(label.trim()) > 128 || /[\p{Cc}]/u.test(label)))
    throw new Error("Invalid base hold-label policy");
  return ["state::do-not-merge", "do-not-merge", "control::hold", ...labels.map(label => label.trim())];
}

async function readCandidate({ github, repo, number, id, receipt, app, holdLabels }) {
  const { repository } = await github.graphql(READ, { ...repo, number })
    .catch(error => { throw candidateReadError(error); });
  const pr = repository?.pullRequest;
  if (pr?.id !== id || pr.isCrossRepository !== false ||
      pr.author?.__typename !== "Bot" || pr.author.login !== app ||
      pr.headRefName !== receipt.branch || pr.headRefOid !== receipt.head ||
      pr.baseRefName !== "main")
    throw new Error("PR identity, recorded base or exact head changed");
  const main = repository.main?.target?.oid;
  if (!oid(main)) throw new Error("Cannot resolve protected main for fold admission");
  if (pr.state === "MERGED") return { pr, main };
  if (pr.state !== "OPEN" || pr.isDraft !== false ||
      pr.reviewDecision === "CHANGES_REQUESTED" || pr.reviewDecision === "REVIEW_REQUIRED")
    throw new Error("PR is closed, draft or has a blocking review decision");
  if (repository.freezes.totalCount !== 0 || pr.labels.pageInfo.hasNextPage !== false ||
      pr.labels.nodes.some(({ name }) => holdLabels.includes(name)))
    throw new Error("PR hold, repository freeze or incomplete hold evidence");
  return { pr, main };
}

async function readProtectedSquashRules(github, repo) {
  // The branch rules endpoint exposes effective queue policy with Metadata read.
  const rules = await github.paginate("GET /repos/{owner}/{repo}/rules/branches/{branch}",
    { ...repo, branch: "main", per_page: 100 });
  const queues = rules.filter(rule => rule.type === "merge_queue");
  if (!queues.length || queues.some(rule => rule.parameters?.merge_method !== "SQUASH"))
    throw new Error("Protected squash merge queue is unavailable");
  return rules;
}

async function currentRequiredChecks({ github, repo, number, receipt }) {
  const rules = await readProtectedSquashRules(github, repo);
  const checks = rules.filter(rule => rule.type === "required_status_checks")
    .flatMap(rule => rule.parameters.required_status_checks);
  // GitHub Actions is the source of this repository's CI. Any other required
  // integration needs an explicit admission contract before automation.
  if (!requiredMinimum.every(name => checks.some(check => check.context === name)) ||
      checks.some(check => check.integration_id != null && check.integration_id !== 15368))
    throw new Error("Current required CI policy differs");

  const pending = [];
  let ci;
  for (const workflow of ["ci.yml", "agent-session-tempdir-probe.yml"]) {
    const contexts = checks.map(check => check.context).filter(context =>
      (context === "agent-session tempdir probe") === (workflow !== "ci.yml"));
    if (!contexts.length) continue;
    const runs = await github.paginate(github.rest.actions.listWorkflowRuns,
      { ...repo, workflow_id: workflow, event: "pull_request", head_sha: receipt.head, per_page: 100 });
    const run = runs.filter(run => run.pull_requests.some(pr => pr.number === number))
      .sort((a, b) => b.id - a.id)[0];
    if (!run) { pending.push(...contexts); continue; }
    const eventPR = run.pull_requests.find(pr => pr.number === number);
    if (run.event !== "pull_request" || run.path !== `.github/workflows/${workflow}` ||
        run.head_repository?.full_name !== `${repo.owner}/${repo.repo}` || run.head_sha !== receipt.head ||
        eventPR.head.sha !== receipt.head || eventPR.head.ref !== receipt.branch ||
        eventPR.base.sha !== receipt.base || eventPR.base.ref !== "main")
      throw new Error("CI provenance does not match the exact fold PR, head and base");
    const jobs = await github.paginate(github.rest.actions.listJobsForWorkflowRunAttempt,
      { ...repo, run_id: run.id, attempt_number: run.run_attempt, per_page: 100 });
    for (const context of contexts) {
      const matches = jobs.filter(job => job.name === context);
      if (matches.length > 1 || (matches.length === 1 && matches[0].head_sha !== receipt.head))
        throw new Error(`Invalid required check provenance: ${context}`);
      const job = matches[0];
      if (job?.status === "completed" && job.conclusion !== "success")
        throw new Error(`Current required check did not pass: ${context} (${job.conclusion})`);
      if (!job || job.status !== "completed") {
        if (run.status === "completed" && run.conclusion !== "success")
          throw new Error(`Current required check did not pass: ${context} (workflow ${run.conclusion})`);
        pending.push(context);
      }
    }
    if (run.status === "completed" && run.conclusion !== "success")
      throw new Error(`Required PR CI failed: ${workflow} (${run.conclusion})`);
    if (run.status !== "completed" && contexts.every(context => !pending.includes(context)))
      pending.push(`${workflow} workflow`);
    if (workflow === "ci.yml") ci = run.html_url;
  }
  return { ci: pending.length ? null : ci, pending };
}

function matchesQueueEntry(entry, prId, head) {
  // The queue's headCommit belongs to the merge group.
  return entry?.id && entry.pullRequest?.id === prId && entry.pullRequest.headRefOid === head;
}

function readMerge({ git, receipt, pr }) {
  const merge = pr.mergeCommit?.oid;
  if (!oid(merge)) return null;
  git("fetch", "--no-tags", "origin", "refs/heads/main");
  const main = git("rev-parse", "FETCH_HEAD");
  git("merge-base", "--is-ancestor", merge, main);
  for (const ref of [merge, main]) {
    if (git("--literal-pathspecs", "ls-tree", "-r", "--name-only", ref, "--", ...receipt.removed))
      throw new Error("A captured fragment still exists in the merged result or main");
  }
  return { status: "merged", mergeSha: merge, main, capturedPaths: receipt.removed };
}

async function admitExactFold({ github, writer, repo, candidate, receipt, app, root, env, note,
  git = checkoutGit(root, env), pause, clock, admissionDeadline }) {
  if (receipt.status === "empty") {
    await note("empty", { status: "empty", base: receipt.base, head: null,
      tree: receipt.tree, capturedPaths: [] });
    return;
  }
  if (!Number.isSafeInteger(candidate?.number) || !candidate.node_id)
    throw new Error("Missing provider PR identity");
  const { number, node_id: id } = candidate;
  const prUrl = `https://github.com/${repo.owner}/${repo.repo}/pull/${number}`;
  await note("admission", { pr: prUrl, base: receipt.base, head: receipt.head,
    tree: receipt.tree, capturedPaths: receipt.removed });
  const holdLabels = readHoldLabels(git, receipt.base);
  const read = async (beforeEnqueue = true) => {
    const { pr, main } = await readCandidate({ github, repo, number, id, receipt, app, holdLabels });
    if (beforeEnqueue && pr.state === "OPEN" && !pr.isInMergeQueue) {
      if (pr.queueHistory.nodes.length) throw new Error("Fold already left the merge queue");
      if (main !== receipt.base) throw new FoldBaseMoved();
    }
    return pr;
  };
  const readWithQueuePolicy = async (beforeEnqueue = true) => {
    const pr = await read(beforeEnqueue);
    if (pr.state === "OPEN") await readProtectedSquashRules(github, repo);
    return pr;
  };
  let pr = await readWithQueuePolicy();
  let submitted = false;

  if (pr.state === "OPEN" && !pr.isInMergeQueue) {
    await note("required-checks");
    let checks;
    let delay = 15_000;
    while (!(checks = await currentRequiredChecks({ github, repo, number, receipt })).ci) {
      if (clock() >= admissionDeadline)
        throw new Error(`Required check timeout after 30 minutes; pending: ${checks.pending.join(", ")}`);
      await pause(Math.min(delay, admissionDeadline - clock()));
      delay = Math.min(delay * 2, 60_000);
      pr = await readWithQueuePolicy();
      if (pr.state !== "OPEN" || pr.isInMergeQueue)
        throw new Error("PR queue state changed while waiting for required CI");
    }
    // Read fresh policy and CI a second time, then reread base, head and holds
    // immediately before asking GitHub to CAS the exact approved head.
    const { ci } = await currentRequiredChecks({ github, repo, number, receipt });
    if (!ci) throw new Error("Required PR CI is no longer passing");
    await note("enqueue", { ci });
    await readProtectedSquashRules(github, repo);
    pr = await read();
    if (pr.state !== "OPEN" || pr.isInMergeQueue || pr.queueHistory.nodes.length)
      throw new Error("PR queue state changed before exact-head enqueue");
    const { enqueuePullRequest } = await writer.graphql(ENQUEUE, { id: pr.id, head: receipt.head });
    const entry = enqueuePullRequest?.mergeQueueEntry;
    if (!matchesQueueEntry(entry, pr.id, receipt.head))
      throw new Error("GitHub did not return an exact-head queue receipt");
    submitted = true;
    await note("queued", { queueId: entry.id, queueState: entry.state });
  } else if (pr.isInMergeQueue) {
    const entry = pr.mergeQueueEntry;
    if (!matchesQueueEntry(entry, pr.id, receipt.head) ||
        pr.lastEnqueue.nodes[0]?.actor?.login !== app)
      throw new Error("Existing queue entry is not this App's exact head");
    await note("queued", { queueId: entry.id, queueState: entry.state });
  }

  await note("merge-receipt");
  const deadline = clock() + 95 * 60_000;
  for (;;) {
    pr = await readWithQueuePolicy(false);
    if (pr.state === "MERGED") {
      const event = pr.lastEnqueue.nodes[0];
      if ((!submitted || event) && event?.actor?.login !== app)
        throw new Error("Merged PR has no automatic App queue receipt");
      if (event?.actor?.login === app) await note("merge-receipt", { queueEventId: event.id });
      const result = readMerge({ git, receipt, pr });
      if (result) {
        await note("merged", result);
        return;
      }
    } else if (!pr.isInMergeQueue &&
        pr.queueHistory.nodes[0]?.__typename === "RemovedFromMergeQueueEvent" &&
        pr.queueHistory.nodes[0].reason !== "merged") {
      throw new Error("GitHub removed the fold from the protected merge queue");
    }
    if (clock() >= deadline) throw new Error("Protected queue did not yield a merge receipt within 95 minutes");
    await pause(15_000);
  }
}

async function admitReleaseFold({ clock = Date.now,
  pause = ms => new Promise(resolve => setTimeout(resolve, ms)), ...options }) {
  const { github, repo, app, root, env } = options;
  const admissionDeadline = clock() + 30 * 60_000;
  for (;;) {
    try {
      const { candidate, receipt } = await publishReleaseFold(options);
      try {
        await admitExactFold({ ...options, candidate, receipt, pause, clock, admissionDeadline });
        return;
      } catch (error) {
        if (!(error instanceof FoldBaseMoved)) throw error;
        if (clock() >= admissionDeadline) throw error;
        await refreshPublishedFold(options, receipt, candidate, async base => {
          const git = checkoutGit(root, env);
          const holdLabels = [...readHoldLabels(git, receipt.base), ...readHoldLabels(git, base)];
          await readProtectedSquashRules(github, repo);
          const { pr, main } = await readCandidate({ github, repo, number: candidate.number,
            id: candidate.node_id, receipt, app, holdLabels });
          if (main !== base) throw new FoldBaseMoved();
          if (pr.state !== "OPEN" || pr.isInMergeQueue || pr.queueHistory.nodes.length)
            throw new Error("PR queue state changed before exact-head fold replacement");
        });
      }
    } catch (error) {
      if (!(error instanceof FoldBaseMoved) || clock() >= admissionDeadline) throw error;
      await pause(15_000);
    }
  }
}

module.exports = { admitReleaseFold };
