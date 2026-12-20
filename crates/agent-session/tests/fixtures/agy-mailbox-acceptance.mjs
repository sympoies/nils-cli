// Exercise a managed agy launch and its real ACP bridge through the mailbox CLI.
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFile, spawn, spawnSync } from 'node:child_process';
import { promisify } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { mailboxDaemon } from './mailbox-daemon.mjs';

const binary = realpathSync(process.argv[2]);
const tmuxBinary = process.argv[3] ?? 'tmux';
const root = realpathSync(mkdtempSync(join(tmpdir(), 'agy-mail-')));
const call = promisify(execFile);
const initial = 'synthetic launch prompt';
const inbound = 'synthetic dispatcher message';
const outbound = 'synthetic agy report';
const model = 'fixture-neon-medium';
const hosts = ['dispatcher', 'worker'].map(machine => ({
  machine,
  root: join(root, machine),
  operator: `fixture-operator-${machine}`,
  relay: randomUUID(),
  ingress: randomUUID(),
}));
const [dispatcher, worker] = hosts;

const provider = String.raw`#!/bin/sh
case "$*" in
  --version) echo 'agy 1.5.32'; exit 0 ;;
  'acp --help') echo '  --stdio  Run over stdio'; exit 0 ;;
  models) printf 'fixture-neon-medium\tFixture Neon Medium\n'; exit 0 ;;
  'acp --stdio') ;;
  *) exit 1 ;;
esac
sid=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 2
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 3
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$sid'","modes":{"currentModeId":"default","availableModes":[{"id":"default"}]},"configOptions":[{"id":"model","type":"select","currentValue":"fixture-neon-medium"}]}}'
IFS= read -r line || exit 4
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$sid'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s\n' "$line" >> prompts
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$sid'","update":{"sessionUpdate":"agent_message_chunk"}}}'
      case "$line" in
        *'Unread mailbox messages;'*)
          if [ -f report ]; then
            "${'$'}{AGENT_SESSION_BIN:-agent-session}" message inbox --session "$AGENT_SESSION_ID" --format json > inbox.json
            "${'$'}{AGENT_SESSION_BIN:-agent-session}" message send --from "$AGENT_SESSION_ID" --to dispatcher-session --to-machine dispatcher --body-file report --idempotency-key fixture-report --format json > report.json
          fi ;;
      esac
      printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
      ;;
  esac
done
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
  host.tmux = tmux;
  delete host.env.TMUX;
  args[args.length - 1] = tmux;
  host.workspace = join(host.root, 'checkout');
  mkdirSync(host.workspace);
  await call('git', ['init', '--quiet', '--template='], { cwd: host.workspace, env: host.env });
  const settingsDir = join(env.HOME, '.gemini', 'antigravity-cli');
  mkdirSync(settingsDir, { recursive: true, mode: 0o700 });
  writeFileSync(join(settingsDir, 'settings.json'), '{"agentMode":"plan","toolPermission":"strict","permissions":{"allow":[],"ask":["command(*)"]}}', { mode: 0o600 });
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
  writeFileSync(join(worker.workspace, 'report'), outbound, { mode: 0o600 });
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
  const wake = turns[1].params.prompt[0].text;
  assert.match(wake, /Unread mailbox messages; run .* message inbox /);
  assert(!wake.includes(inbound));

  // Finish the entire probe before reporting any pre-fix contract failures.
  const reportFile = join(worker.workspace, 'report.json');
  const report = await until(() => {
    if (!existsSync(reportFile)) return false;
    const text = readFileSync(reportFile, 'utf8').trim();
    return text && JSON.parse(text);
  }, 'worker mailbox command');
  const reply = report.data ?? report;
  const inbox = JSON.parse(readFileSync(join(worker.workspace, 'inbox.json'), 'utf8'));
  const failures = [];
  function verify(description, assertion) {
    try { assertion(); } catch (error) { failures.push(`${description}: ${error.message}`); }
  }
  verify('owned Console launch selects the dispatch model', () => assert.equal(child.session.model, model));
  verify('list projects the agy journal phase, event and timestamp', () => {
    assert.deepEqual([listed.state, listed.activity, listed.last_activity_at],
      ['waiting', 'turn_completed', completed.semantic_event.observed_at]);
  });
  verify('the ACP child reads its own inbox with its managed capability', () => {
    assert.equal(inbox.ok, true, inbox.error?.code);
    assert(inbox.data.messages.some(message => message.message_id === sent.message_id));
  });
  verify('the ACP child sends to the dispatcher with its managed capability', () => {
    assert.equal(typeof reply.message_id, 'string', report.error?.code);
  });
  assert.deepEqual(failures, []);
  const message = await until(async () => {
    const result = await cli(dispatcher, ['message', 'inbox', '--session', dispatcher.id]);
    return result.messages.find(item => item.message_id === reply.message_id);
  }, 'dispatcher receives report');
  assert.equal(message.sender.session_id, worker.id);
  assert.equal(message.sender.machine, worker.machine);
  const shown = await cli(dispatcher, ['message', 'show', '--session', dispatcher.id, '--message', reply.message_id]);
  assert.equal(shown.body.text, outbound);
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
  rmSync(root, { recursive: true, force: true });
}
