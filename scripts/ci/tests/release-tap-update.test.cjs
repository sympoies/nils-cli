const assert = require('node:assert/strict');
const fs = require('node:fs');
const test = require('node:test');

const workflow = fs.readFileSync('.github/workflows/release.yml', 'utf8');
const script = workflow.split('      - name: Dispatch formula update\n')[1].split('          script: |\n')[1]
  .split('\n').map(line => line.replace(/^            /, '')).join('\n');
const runScript = new (Object.getPrototypeOf(async function () {}).constructor)(
  'process', 'context', 'fetch', 'github', 'core', script,
);

async function fixture(conclusion) {
  const messages = { info: [], warning: [], failed: [] };
  const core = Object.fromEntries(Object.keys(messages).map(key => [key === 'failed' ? 'setFailed' : key, text => messages[key].push(text)]));
  const run = { id: 42, created_at: new Date().toISOString(), display_title: 'Update nils-cli 1.2.3',
    html_url: 'https://github.com/example/tap/actions/runs/42', status: 'completed', conclusion };
  const github = { rest: { actions: { listWorkflowRuns: async () => ({ data: { workflow_runs: [run] } }),
    listJobsForWorkflowRun: async () => {} } },
    paginate: async () => [{ name: 'Brew test (macos-latest)', conclusion: 'cancelled' },
      { name: 'Commit formula update', conclusion: 'skipped' }] };
  await runScript({ env: { HOMEBREW_TAP_DISPATCH_TOKEN: 'fixture' } },
    { ref: 'refs/tags/v1.2.3', repo: { owner: 'example', repo: 'cli' } },
    async () => ({ ok: true }), github, core);
  return messages;
}

test('cancelled tap job warns with the run link and job name', async () => {
  const messages = await fixture('cancelled');
  assert.match(messages.warning.join('\n'), /https:\/\/github\.com\/example\/tap\/actions\/runs\/42/);
  assert.match(messages.warning.join('\n'), /Brew test \(macos-latest\) \(cancelled\)/);
  assert.equal(messages.failed.length, 0);
});

test('successful tap run reports success without a warning', async () => {
  const messages = await fixture('success');
  assert.match(messages.info.join('\n'), /Tap update succeeded.*runs\/42/);
  assert.deepEqual(messages.warning, []);
});
