// Rebind the mounted module across a confirmed clear: the conversation
// restarts under a new provider session id, so the module must rebind and the
// next mailbox notice must deliver natively on the new binding. The host does
// not promise an order between the old conversation's session.end and the new
// one's session.start, so the lifecycle order is a parameter: `end-start`,
// `start-end`, or `end-only` (no second session.start at all).
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs/promises';
import http from 'node:http';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [root, module, order] = process.argv.slice(2);
const boot = JSON.parse(await fs.readFile(join(module, 'bootstrap.json'), 'utf8'));
const source = await fs.readFile(join(module, 'hooks/register.js'), 'utf8');
const { register } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const hooks = new Map();
register((event, callback) => hooks.set(event, callback));
const trace = { authorizations: 0, submits: [], reports: [] };
// Timers the module started and has not cancelled; one tick runs every live one.
const timers = new Set();
const tick = () => { for (const timer of [...timers]) timer.callback(); };
// Async native calls in flight. After the sender returns, the module is drained
// once none remain, so a late bridge reply is never mistaken for a missing offer.
let busy = 0;
const tracked = fn => async (...args) => {
  busy++;
  try { return await fn(...args); } finally { busy--; }
};
let done = false;
let providerSession = 'provider-one';
const prompt = {
  read: tracked(async () => ({ text: '', cursor: 0 })),
  submit: tracked(async value => {
    trace.submits.push(value.text);
    // The provider records the submitted notice on the rebound conversation
    // before the module reports the result, exactly as the acceptance peer does.
    const row = {
      type: 'user', sessionId: providerSession, uuid: crypto.randomUUID(),
      version: boot.provider_version, promptSource: 'system', isSidechain: false,
      cwd: root, origin: { kind: 'plugin', name: 'agent-session-claude-notice', asUser: true },
      message: { role: 'user', content: [{ type: 'text', text: value.text }] },
    };
    const transcript = join(root, 'provider-config/projects/synthetic', `${providerSession}.jsonl`);
    await fs.appendFile(transcript, `${JSON.stringify(row)}\n`);
    return { text: value.text, origin: { kind: 'plugin', name: 'agent-session-claude-notice', asUser: true } };
  }),
};
const api = {
  plugin: { root: module },
  fs: {
    read: tracked(async path => fs.readFile(path, 'utf8')),
    write: tracked((path, text) => fs.writeFile(path, text)),
  },
  env: { get: async name => ({ AGENT_SESSION_ID: boot.launch.session_id,
    AGENT_SESSION_RUNTIME_ID: boot.launch.incarnation })[name] },
  session: {
    id: async () => providerSession,
    version: async () => ({ version: boot.provider_version }),
    surfaces: async () => ['terminal'],
  },
  prompt,
  clock: { every(_ms, callback) {
    const timer = { callback, cancel() { timers.delete(timer); } };
    timers.add(timer);
    return timer;
  } },
  http: {
    fetch: tracked(async (url, options) => {
      const path = new URL(url).pathname;
      if (path === '/authorize') trace.authorizations++;
      else trace.reports.push(JSON.parse(options.body));
      const response = await new Promise((resolve, reject) => {
        const request = http.request({ socketPath: options.socketPath, path,
          method: options.method, headers: options.headers }, res => {
          let text = '';
          res.setEncoding('utf8');
          res.on('data', chunk => { text += chunk; });
          res.on('end', () => {
            if (path === '/authorize' && res.statusCode !== 200) done = true;
            resolve({ ok: res.statusCode === 200, status: res.statusCode, text });
          });
        });
        request.on('error', error => {
          if (path === '/authorize') done = true;
          reject(error);
        });
        request.end(options.body);
      });
      if (path === '/result') done = true;
      return response;
    }),
  },
};
const start = () => hooks.get('session.start')(api, { isInteractive: true, surface: 'terminal' }, async e => e);
// The host reports the conversation that ended, not the one that replaced it.
const end = sessionId => hooks.get('session.end')(api, { reason: 'clear', sessionId }, async e => e);
const boundTo = async () => JSON.parse(await fs.readFile(join(module, 'ready.json'), 'utf8')).binding?.provider_session_id;
await start();
assert.equal(await boundTo(), 'provider-one');
// A confirmed clear restarts the conversation under a new provider session id.
providerSession = 'provider-two';
if (order === 'end-start') {
  await end('provider-one');
  await start();
} else if (order === 'start-end') {
  await start();
  await end('provider-one');
} else {
  assert.equal(order, 'end-only');
  await end('provider-one');
  // No second start: only the module's own polling can notice the new conversation.
  // A poll can read the file while the module writes it (sympoies/nils-cli#4949).
  let incomplete;
  for (let i = 0; i < 500; i++) {
    try {
      const bound = await boundTo();
      incomplete = undefined;
      if (bound === 'provider-two') break;
    } catch (error) {
      if (!(error instanceof SyntaxError)) throw error;
      incomplete = error;
    }
    tick();
    await delay(2);
  }
  assert.ok(!incomplete, `ready.json was still not complete JSON at the last poll: ${incomplete}`);
}
// Tell the test the module finished the clear lifecycle and is polling again.
// Whether it rebound to the new provider session id is the test's assertion.
await fs.writeFile(join(root, 'module-clear-ready'), '');
// The sender closes stdin once it has returned. Waiting for that event, not a
// wall-clock deadline, keeps the module deterministic on a loaded host: after it
// fires, the module gets a few idle ticks to finish before the result is judged.
let senderFinished = false;
process.stdin.on('end', () => { senderFinished = true; });
process.stdin.resume();
let idleTicks = 0;
while (!done) {
  tick();
  await delay(2);
  if (senderFinished) {
    idleTicks = busy === 0 ? idleTicks + 1 : 0;
    if (idleTicks >= 3) break;
  }
}
assert.ok(done, 'sender finished before the module completed the synthetic offer: '
  + JSON.stringify({ trace, busy }));
await delay(10);
await end(providerSession);
console.log(JSON.stringify(trace));