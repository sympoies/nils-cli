// Execute the mounted module against synthetic native APIs and the real notice bridge.
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import http from 'node:http';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [root, module, mode] = process.argv.slice(2);
const boot = JSON.parse(await fs.readFile(join(module, 'bootstrap.json'), 'utf8'));
const source = await fs.readFile(join(module, 'hooks/register.js'), 'utf8');
const { register } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const hooks = new Map();
register((event, callback) => hooks.set(event, callback));
const trace = { reads: [], authorizations: 0, submits: [], clears: 0, reports: [] };
let tick;
// Async native calls in flight. After the sender returns, the module is drained
// once none remain, so a late bridge reply is never mistaken for a missing offer.
let busy = 0;
const tracked = fn => async (...args) => {
  busy++;
  try { return await fn(...args); } finally { busy--; }
};
let offered = false;
let done = false;
const prompt = {
  read: tracked(async () => {
    const text = await fs.readFile(join(root, 'composer'), 'utf8');
    const cursor = mode === 'cursor-before' ? 1 : text.length;
    trace.reads.push({ text, cursor });
    return { text, cursor };
  }),
  async submit(value) { trace.submits.push(value); throw new Error('unexpected submit'); },
  async clear() { trace.clears++; throw new Error('unexpected clear'); },
};
const api = {
  plugin: { root: module },
  fs: {
    read: tracked(async path => {
      const text = await fs.readFile(path, 'utf8');
      if (path.endsWith('/offer.json') && JSON.parse(text).op) offered = true;
      return text;
    }),
    write: tracked((path, text) => fs.writeFile(path, text)),
  },
  env: { get: async name => ({ AGENT_SESSION_ID: boot.launch.session_id,
    AGENT_SESSION_RUNTIME_ID: boot.launch.incarnation })[name] },
  session: {
    id: async () => 'provider-one',
    version: async () => ({ version: boot.provider_version }),
    surfaces: async () => ['terminal'],
  },
  prompt,
  clock: { every(_ms, callback) { tick = callback; return { cancel() {} }; } },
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
      if (path === '/authorize' && response.ok && mode === 'draft-after') {
        await fs.writeFile(join(root, 'composer'), 'new human draft');
      }
      if (path === '/result') done = true;
      return response;
    }),
  },
};
if (mode === 'draft-before') await fs.writeFile(join(root, 'composer'), 'native human draft');
await hooks.get('session.start')(api, { isInteractive: true, surface: 'terminal' }, async e => e);
assert.equal(typeof tick, 'function');
// Tell the test the module is polling, so the sender never races its startup.
await fs.writeFile(join(root, 'module-ready'), '');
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
  if (offered && trace.reads.length && trace.authorizations === 0) done = true;
  if (senderFinished) {
    idleTicks = busy === 0 ? idleTicks + 1 : 0;
    if (idleTicks >= 3) break;
  }
}
assert.ok(done, 'sender finished before the module completed the synthetic offer: '
  + JSON.stringify({ mode, offered, busy, trace }));
await delay(10);
await hooks.get('session.end')(api, {}, async e => e);
console.log(JSON.stringify(trace));
