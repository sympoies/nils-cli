// Exercise a managed agy launch and its real ACP bridge through the mailbox CLI.
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { createServer as createSocketServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFile, spawn, spawnSync } from 'node:child_process';
import { promisify } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { mailboxDaemon } from './mailbox-daemon.mjs';

const binary = realpathSync(process.argv[2]);
const tmuxBinary = process.argv[3] ?? 'tmux';
const root = realpathSync(mkdtempSync(join(tmpdir(), 'agy-mail-')));
const cache = createSocketServer(socket => socket.destroy());
const call = promisify(execFile);
const initial = 'synthetic launch prompt';
const inbound = randomUUID();
const model = 'fixture-neon-medium';
const hosts = ['dispatcher', 'worker'].map(machine => ({
  machine,
  root: join(root, machine),
  operator: `fixture-operator-${machine}`,
  relay: randomUUID(),
  ingress: randomUUID(),
}));
const [dispatcher, worker] = hosts;

// Run inside the managed ACP child. No dispatcher state is in scope here.
async function providerMain() {
  const { appendFileSync, writeFileSync } = await import('node:fs');
  const { createInterface } = await import('node:readline');
  const { execFileSync } = await import('node:child_process');
  const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
  const sid = 'f9bff36a-8b35-4a34-8be3-706623580c78';
  const emit = frame => console.log(JSON.stringify({ jsonrpc: '2.0', ...frame }));
  const update = row => emit({ method: 'session/update', params: { sessionId: sid, update: row } });
  const next = async () => JSON.parse((await lines.next()).value);
  let requestId = 900;
  async function mailbox(action, ...args) {
    const id = requestId++;
    const bin = process.env.AGENT_SESSION_BIN;
    const argv = ['message', action, '--session', process.env.AGENT_SESSION_ID, ...args, '--format', 'json'];
    const toolCall = { kind: 'execute', toolCallId: String(id), rawInput: { CommandLine: [bin, ...argv].join(' ') } };
    const options = [{ kind: 'allow_once', optionId: 'allow' }, { kind: 'reject_once', optionId: 'deny' }];
    emit({ id, method: 'session/request_permission', params: { sessionId: sid, toolCall, options } });
    const permission = await next();
    if (permission.id !== id || permission.result.outcome.optionId !== 'allow') throw Error('permission refused');
    const result = JSON.parse(execFileSync(bin, argv, { encoding: 'utf8', timeout: 10000 }));
    return result.data ?? result;
  }
  emit({ id: (await next()).id, result: { protocolVersion: 1 } });
  emit({ id: (await next()).id, result: {
    sessionId: sid, modes: { currentModeId: 'default', availableModes: [{ id: 'default' }] },
    configOptions: [{ id: 'model', type: 'select', currentValue: 'fixture-neon-medium' }],
  } });
  emit({ id: (await next()).id, result: {} });
  update({ sessionUpdate: 'current_mode_update', currentModeId: 'default' });
  let launched = false;
  let replied = false;
  for await (const line of lines) {
    const frame = JSON.parse(line);
    if (frame.method !== 'session/prompt') continue;
    appendFileSync('prompts', line + '\n');
    if (!launched && frame.params.prompt[0].text === 'synthetic launch prompt') {
      launched = true;
      update({ sessionUpdate: 'tool_call', toolCallId: 'build', title: 'Build', status: 'in_progress' });
      update({ sessionUpdate: 'tool_call_update', toolCallId: 'build', status: 'completed' });
    } else if (launched && !replied) {
      replied = true;
      const inbox = await mailbox('inbox');
      const message = inbox.messages[0];
      const shown = await mailbox('show', '--message', message.message_id);
      writeFileSync('report', 'received ' + shown.body.text, { mode: 0o600 });
      const reply = await mailbox('reply', '--message', shown.message_id, '--if-revision', String(shown.revision),
        '--body-file', 'report', '--idempotency-key', 'fixture-report');
      writeFileSync('report.json', JSON.stringify({ message, shown, reply }));
    }
    emit({ id: frame.id, result: { stopReason: 'end_turn' } });
  }
}

const provider = `#!/bin/sh
case "$*" in
  --version) echo 'agy 1.5.32' ;;
  'acp --help') echo '  --stdio  Run over stdio' ;;
  models) printf 'fixture-neon-medium\\tFixture Neon Medium\\n' ;;
  'acp --stdio') exec '${process.execPath.replaceAll("'", "'\\''")}' "$0.mjs" ;;
  *) exit 1 ;;
esac
`;

function address(host) {
  return { machine: host.machine, session_id: host.id, session_incarnation: host.incarnation };
}

function register(host, session) {
  host.id = session.id;
  host.incarnation = session.session_incarnation;
  const digest = createHash('sha256').update(host.incarnation).digest('hex');
  host.capabilityFile = join(host.root, 'sessions', host.id, 'coordination', `capability-${digest}`);
}

async function api(host, route, body, ingress = false) {
  return fetch(host.url + route, {
    method: body ? 'POST' : 'GET',
    headers: {
      Authorization: `Bearer ${host.operator}`,
      ...(body && { 'Content-Type': 'application/json' }),
      ...(ingress && { 'X-Agent-Session-Relay-Token': host.ingress }),
    },
    body: body && JSON.stringify(body),
    signal: AbortSignal.timeout(8000),
  });
}

let statusMode = 'normal';
let statusCalls = 0;
const relay = createServer(async (req, res) => {
  const respond = (status, body) => res.writeHead(status, { 'Content-Type': 'application/json' }).end(JSON.stringify(body));
  try {
    const source = hosts.find(host => req.headers.authorization === `Bearer ${host.relay}`);
    assert(source?.id);
    const url = new URL(req.url, 'http://localhost');
    if (url.pathname === '/api/coordination/peers/v1') {
      assert.equal(url.searchParams.get('source_session_id'), source.id);
      assert.equal(url.searchParams.get('source_incarnation'), source.incarnation);
      const peers = [];
      // Only the owner-bound launch returned by Console is eligible. Use
      // the daemon's actual list and broker readiness for the advertised row.
      for (const host of hosts.filter(candidate => candidate.id)) {
        const { data } = await (await api(host, '/sessions')).json();
        const row = data.sessions.find(session => session.id === host.id);
        if (row?.session_incarnation === host.incarnation) {
          peers.push({ ...address(host), messaging_supported: row.coordination_available && data.coordination.remote_messaging_supported });
        }
      }
      return respond(200, { schema_version: 'agent-session.remote-peers.v1', peers });
    }
    let text = '';
    for await (const chunk of req) text += chunk;
    const body = JSON.parse(text);
    if (url.pathname === '/api/coordination/sessions/v1') {
      assert.equal(source, dispatcher);
      assert.equal(body.machine, worker.machine);
      const response = await api(worker, '/sessions', body.session);
      const result = await response.json();
      if (response.ok) register(worker, result.data.session);
      return respond(response.status, result);
    }
    if (url.pathname === '/api/coordination/wake-status/v1') {
      assert.deepEqual(Object.keys(body).sort(), ['from', 'message_id', 'to']);
      assert.deepEqual(body.from, address(source));
      assert.deepEqual(body.to, address(worker));
      statusCalls++;
      if (statusMode === 'unsupported') return respond(404, {});
      const result = await api(worker, '/coordination/messages/wake-status/v1', body, true);
      const projection = await result.json();
      if (statusMode === 'foreign') projection.from.session_incarnation = 'another';
      if (statusMode === 'untrusted') projection.wake.reason = 'private-content';
      if (statusMode === 'untrusted-detail') projection.wake.detail = 'private-content';
      return respond(result.status, projection);
    }
    assert.equal(url.pathname, '/api/coordination/relay/v1');
    assert.deepEqual(body.from, address(source));
    const target = hosts.find(host => host.machine === body.to.machine);
    assert.deepEqual(body.to, address(target));
    const response = await api(target, '/coordination/messages/receive/v1', body, true);
    respond(response.status, await response.json());
  } catch (error) {
    console.error(error);
    respond(500, { error: { code: 'fixture-relay-failed' } });
  }
});

async function until(check, description) {
  const deadline = Date.now() + 15000;
  do {
    const result = await check();
    if (result) return result;
    await delay(100);
  } while (Date.now() < deadline);
  assert.fail(`timed out waiting for ${description}`);
}

async function cli(host, args, extra = {}) {
  const { stdout } = await call(binary, [...args, '--format', 'json'], {
    cwd: host.workspace, env: { ...host.env, AGENT_SESSION_ID: host.id, AGENT_SESSION_CAPABILITY_FILE: host.capabilityFile, ...extra },
    timeout: 25000,
  });
  const json = JSON.parse(stdout);
  return json.data ?? json;
}

async function start(host, relayUrl) {
  mkdirSync(host.root, { mode: 0o700 });
  const { args, env } = mailboxDaemon(root, host, { relayUrl });
  const tmux = join(host.root, 'fixture-tmux');
  const executable = "'" + tmuxBinary.replaceAll("'", "'\\''") + "'";
  writeFileSync(tmux, '#!/bin/sh\nexec ' + executable + ' -S "$(dirname "$0")/tmux.sock" -f /dev/null "$@"\n', { mode: 0o700 });
  host.env = { ...env, PATH: `${join(binary, '..')}:${env.PATH}`, AGENT_SESSION_TMUX_BIN: tmux, AGENT_SESSION_AGY_BIN: join(host.root, 'agy') };
  if (cache.listening) host.env.SCCACHE_SERVER_UDS = cache.address();
  host.tmux = tmux;
  delete host.env.TMUX;
  args[args.length - 1] = tmux;
  host.workspace = join(host.root, 'checkout');
  mkdirSync(host.workspace);
  await call('git', ['init', '--quiet', '--template='], { cwd: host.workspace, env: host.env });
  const settingsDir = join(env.HOME, '.gemini', 'antigravity-cli');
  mkdirSync(settingsDir, { recursive: true, mode: 0o700 });
  writeFileSync(join(settingsDir, 'settings.json'), '{"agentMode":"plan","toolPermission":"strict","permissions":{"allow":[],"ask":["command(*)"]}}', { mode: 0o600 });
  writeFileSync(host.env.AGENT_SESSION_AGY_BIN + '.mjs', '(' + providerMain.toString() + ')();');
  writeFileSync(host.env.AGENT_SESSION_AGY_BIN, provider, { mode: 0o700 });
  host.daemon = spawn(binary, args, { env: host.env, stdio: ['pipe', 'ignore', 'inherit'] });
  host.daemon.stdin.end(host.operator);
  const endpoint = join(host.root, 'coordination', 'daemon-endpoint.json');
  host.url = await until(() => {
    assert.equal(host.daemon.exitCode, null);
    return existsSync(endpoint) && JSON.parse(readFileSync(endpoint, 'utf8')).url;
  }, 'daemon endpoint');
}

try {
  // Both the CLI and the remote daemon can find sccache on the system PATH.
  if (process.platform === 'linux') {
    await new Promise((resolve, reject) => {
      cache.once('error', reject).listen(join(root, 'cache.sock'), resolve);
    });
  }
  await new Promise(resolve => relay.listen(0, '127.0.0.1', resolve));
  const relayUrl = `http://127.0.0.1:${relay.address().port}`;
  await start(dispatcher, relayUrl);
  await start(worker, relayUrl);
  const parent = await cli(dispatcher, ['start', '--agent', 'agy', '--id', 'dispatcher-session', '--no-parent']);
  register(dispatcher, parent);
  const child = await cli(dispatcher, ['start', '--via-console', '--machine', worker.machine, '--agent', 'agy',
    '--cwd', worker.workspace, '--prompt', initial], { AGENT_SESSION_AGY_MODEL: model });
  assert.equal(child.session.id, worker.id);
  const completed = await until(async () => {
    const status = await cli(worker, ['activity', 'status', worker.id]);
    return status.turn_state.phase === 'waiting' && status.turn_state.last_turn && status.turn_state;
  }, 'initial turn completion');

  const peers = await cli(dispatcher, ['message', 'peers', '--session', dispatcher.id]);
  assert.deepEqual(peers.peers.find(peer => peer.session_id === worker.id), { ...address(worker), messaging_supported: true });
  const listed = (await cli(worker, ['list'])).find(session => session.id === worker.id);
  const bodyFile = join(dispatcher.workspace, 'message');
  writeFileSync(bodyFile, inbound, { mode: 0o600 });
  const sent = await cli(dispatcher, ['message', 'send', '--from', dispatcher.id, '--to', worker.id,
    '--to-machine', worker.machine, '--body-file', bodyFile, '--idempotency-key', 'fixture-wake']);
  const prompts = join(worker.workspace, 'prompts');
  const turns = await until(() => {
    const lines = readFileSync(prompts, 'utf8').trim().split('\n');
    return lines.length > 1 && lines.map(line => JSON.parse(line));
  }, 'new ACP mailbox turn');
  assert.equal(turns.length, 2);
  assert.notEqual(turns[0].id, turns[1].id);
  assert.equal(turns[0].params.sessionId, turns[1].params.sessionId);
  assert.equal(turns[0].params.prompt[0].text, initial);
  const wake = turns[1].params.prompt[0].text;
  assert.match(wake, /Unread mailbox messages; run .* message inbox /);
  assert(!wake.includes(inbound));

  const reportFile = join(worker.workspace, 'report.json');
  const report = await until(() => {
    if (!existsSync(reportFile)) return false;
    const text = readFileSync(reportFile, 'utf8').trim();
    return text && JSON.parse(text);
  }, 'worker mailbox command');
  const { message: received, shown: read, reply } = report;
  assert.equal(child.session.model, model);
  assert.deepEqual([listed.state, listed.activity, listed.last_activity_at],
    ['waiting', 'turn_completed', completed.semantic_event.observed_at]);
  assert.equal(received.message_id, sent.message_id);
  assert.equal(received.state, 'unread');
  assert.equal(read.message_id, sent.message_id);
  assert.equal(read.state, 'read');
  assert.equal(read.revision, received.revision + 1);
  assert.equal(read.body.text, inbound);
  assert.equal(typeof reply.message_id, 'string');
  const message = await until(async () => {
    const result = await cli(dispatcher, ['message', 'inbox', '--session', dispatcher.id]);
    return result.messages.find(item => item.message_id === reply.message_id);
  }, 'dispatcher receives report');
  assert.equal(message.sender.session_id, worker.id);
  assert.equal(message.sender.machine, worker.machine);
  const shown = await cli(dispatcher, ['message', 'show', '--session', dispatcher.id, '--message', reply.message_id]);
  assert.equal(shown.reply_to, sent.message_id);
  assert.equal(shown.body.text, 'received ' + inbound);
  // A later prompt that receives only end_turn has no evidence of provider work.
  const ignored = await cli(dispatcher, ['message', 'send', '--from', dispatcher.id, '--to', worker.id,
    '--to-machine', worker.machine, '--body-file', bodyFile, '--idempotency-key', 'fixture-empty-turn']);
  const settledWake = () => {
    const registry = JSON.parse(readFileSync(join(worker.root, 'coordination', 'registry.json'), 'utf8'));
    return Object.values(registry.notifications).find(entry =>
      entry.attempted_message_ids?.includes(ignored.message_id) && entry.state !== 'attempting');
  };
  const receipt = await until(settledWake, 'wake settlement');
  assert.equal(receipt.state, 'attempt_unknown');
  assert.equal(receipt.last_reason, 'agy-no-provider-work');
  assert.match(wake, /message show --session .* --message MESSAGE_ID/);
  const lookup = () => cli(dispatcher, ['message', 'delivery', '--session', dispatcher.id, '--message', ignored.message_id]);
  const status = await lookup();
  assert.equal(status.state, 'delivered');
  assert.deepEqual(status.wake, { state: 'attempt_unknown', reason: 'agy-no-provider-work', detail: null });
  assert.equal(statusCalls, 1);
  const query = { message_id: ignored.message_id, from: address(dispatcher), to: address(worker) };
  const route = '/coordination/messages/wake-status/v1';
  assert.equal((await api(worker, route, query)).status, 401);
  const allowed = await api(worker, route, query, true);
  assert.equal(allowed.status, 200);
  assert.deepEqual(await allowed.json(), { ...query, wake: status.wake });
  const missing = await api(worker, route, { ...query, message_id: randomUUID() }, true);
  assert.equal(missing.status, 401);
  const denied = await missing.json();
  for (const invalid of [
    { from: { ...query.from, session_id: 'other' } },
    { from: { ...query.from, session_incarnation: 'stale' } },
    { to: { ...query.to, session_incarnation: 'stale' } },
    { to: { ...query.to, machine: 'other' } },
  ]) {
    const response = await api(worker, route, { ...query, ...invalid }, true);
    assert.equal(response.status, missing.status);
    assert.deepEqual(await response.json(), denied);
  }
  for (statusMode of ['foreign', 'untrusted', 'unsupported']) {
    const result = await lookup();
    assert.equal(result.state, 'delivered');
    assert.deepEqual(result.wake, { state: 'unavailable', detail: null,
      reason: statusMode === 'unsupported' ? 'wake-status-unsupported' : 'wake-status-unavailable' });
  }
  statusMode = 'untrusted-detail';
  assert.deepEqual((await lookup()).wake, status.wake);
  statusMode = 'normal';
  const drained = await cli(worker, ['message', 'show', '--session', worker.id, '--message', ignored.message_id]);
  assert.equal(drained.state, 'read');
  await until(() => settledWake()?.last_reason === 'mailbox-drained', 'recipient drain settlement');
  assert.deepEqual((await lookup()).wake, { state: 'attempt_unknown', reason: 'mailbox-drained', detail: null });
  assert.equal(readFileSync(prompts, 'utf8').trim().split('\n').length, 3);
  console.log('agy mailbox fixture passed: owned discovery, new ACP turn, inbound read, outbound report, list activity');
} catch (error) {
  console.error(error.name + ': ' + error.message);
  process.exitCode = 1;
} finally {
  for (const host of hosts) {
    if (host.daemon) {
      host.daemon.kill();
      if (host.daemon.exitCode === null && host.daemon.signalCode === null) {
        await new Promise(resolve => host.daemon.once('exit', resolve));
      }
    }
    if (host.tmux) spawnSync(host.tmux, ['kill-server'], { env: host.env, timeout: 5000 });
  }
  relay.closeAllConnections();
  await new Promise(resolve => relay.close(resolve));
  if (cache.listening) await new Promise(resolve => cache.close(resolve));
  rmSync(root, { recursive: true, force: true });
}
