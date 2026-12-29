#!/usr/bin/env node
// Disposable private roots, fixture identities only; no provider/model invocation.
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, chmodSync, rmSync, existsSync, symlinkSync, renameSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';
import { serviceReplyCases } from './service-mailbox-replies.mjs';
import { writeHeartbeat } from './remote-mailbox-heartbeat.mjs';
import { mailboxDaemon } from './mailbox-daemon.mjs';
import { holdRegistryLock } from './remote-mailbox-registry-contention.mjs';

const binary = process.argv[process.argv.indexOf('--agent-session-bin') + 1];
assert(binary, 'requires exact binary');
const root = mkdtempSync(join(tmpdir(), 'nils-service-mailbox-'));
const hash = value => createHash('sha256').update(value).digest('hex');
const now = () => Math.floor(Date.now() / 1000);
const privateWrite = (path, value) => { writeFileSync(path, typeof value === 'string' ? value : JSON.stringify(value), { mode: 0o600 }); chmodSync(path, 0o600); };
const machineArg = flag => process.argv.includes(flag) ? process.argv[process.argv.indexOf(flag) + 1] : null;
const hosts = ['alpha', 'beta'].map((label, index) => ({ machine: machineArg(index === 0 ? '--source-machine' : '--target-machine') ?? label, root: join(root, label), session: `${label}-recipient`, incarnation: randomUUID(), capability: randomUUID() + randomUUID(), operator: randomUUID() + randomUUID(), relay: randomUUID() + randomUUID(), ingress: randomUUID() + randomUUID() }));
const [source, target] = hosts;
const service = { id: 'reporter', generation: 'generation-1', token: randomUUID() + randomUUID(), credential: join(root, 'service-credential'), admission: join(root, 'service-admission.json') };
const address = host => ({ machine: host.machine, session_id: host.session, session_incarnation: host.incarnation });
const origin = () => ({ machine: source.machine, service_id: service.id, service_generation: service.generation });
const checks = [];
let edge, heartbeat, hold = false, dropOnce = false, discoveryDenied = false, oldRelay = false, serviceDiscoveryRefusal = null;
let serviceDiscoveries = 0, downgradeOnDiscovery = false;
const serviceEntry = principal => ({
  service_id: principal.id, service_generation: principal.generation, credential_file: principal.credential,
});
function admission(entries = [serviceEntry(service)], retired = []) {
  const next = service.admission + '.next';
  privateWrite(next, { schema_version: 'agent-session.mailbox-services.v2', services: entries, retired });
  renameSync(next, service.admission);
}
function seed(host) {
  const sessionRoot = join(host.root, 'sessions', host.session);
  mkdirSync(join(sessionRoot, 'coordination'), { recursive: true, mode: 0o700 });
  mkdirSync(join(host.root, 'coordination'), { recursive: true, mode: 0o700 });
  privateWrite(join(sessionRoot, 'session.json'), { schema_version: 'agent-session.session.v1', id: host.session, agent: 'codex', mode: 'interactive', title: 'mailbox fixture', title_revision: 0, cwd: root, tmux_session: 'fixture', prompt_file: null, log_file: null, created_at: '2030-01-01T00:00:00Z', updated_at: '2030-01-01T00:00:00Z', coordination_mode: 'advisory', runtime: { kind: 'tmux', tmux_session: 'fixture', generation: 1, started_at: '2030-01-01T00:00:00Z', launch_id: host.incarnation } });
  host.capabilityFile = join(sessionRoot, 'coordination', `capability-${hash(host.incarnation)}`);
  privateWrite(host.capabilityFile, host.capability);
  writeHeartbeat(join(sessionRoot, 'coordination', 'heartbeat'), `${host.incarnation}:${now()}\n`);
  privateWrite(join(host.root, 'coordination', 'registry.json'), { schema_version: 'agent-session.coordination-registry.v1', fingerprint_epoch: 1, fingerprint_key: randomUUID() + randomUUID(), brokers: { [host.session]: { session_id: host.session, incarnation: host.incarnation, coordination_mode: 'advisory', capability_digest: hash(host.capability), generation: 1, state: 'ready', heartbeat_at: '2030-01-01T00:00:00Z', heartbeat_epoch: now() } }, claims: [], operations: [], messages: [], receipts: {}, notifications: {} });
}
async function waitFor(fn, label, ms = 25000) {
  const until = Date.now() + ms;
  while (Date.now() < until) { const value = await fn(); if (value) return value; await delay(100); }
  throw new Error(`timed out: ${label}`);
}
async function start(host, federation = true) {
  const { args, env } = mailboxDaemon(root, host, {
    relayUrl: federation ? edge.url : undefined,
    servicesFile: host === source ? service.admission : undefined,
  });
  const endpoint = join(host.root, 'coordination', 'daemon-endpoint.json');
  rmSync(endpoint, { force: true });
  host.child = spawn(binary, args, { env, stdio: ['pipe', 'ignore', 'pipe'] });
  host.child.stdin.end(host.operator);
  host.stderr ??= ''; host.child.stderr.on('data', data => { if (host.stderr.length < 16384) host.stderr += data.toString(); });
  host.url = await waitFor(() => { if ((host.child.exitCode !== null || host.child.signalCode !== null)) throw new Error('fixture daemon stopped: ' + host.stderr); if (existsSync(endpoint)) return JSON.parse(readFileSync(endpoint, 'utf8')).url; }, 'endpoint');
  await waitFor(async () => { try { return (await fetch(host.url + '/healthz')).ok; } catch { return false; } }, 'health');
}
async function stop(host) {
  if (!host.child) return;
  const child = host.child; if ((child.exitCode !== null || child.signalCode !== null)) { host.child = null; return; } child.kill('SIGTERM');
  await Promise.race([new Promise(resolve => child.once('exit', resolve)), delay(3000)]);
  if (child.exitCode === null && child.signalCode === null) { child.kill('SIGKILL'); await new Promise(resolve => child.once('exit', resolve)); }
  host.child = null;
}
const payload = (key, extra = {}) => ({ service_id: service.id, service_generation: service.generation, to_session: source.session, to_machine: null, body: 'PRIVATE-SERVICE-BODY-CANARY', idempotency_key: key, expires_in: null, expected_recipient_incarnation: null, ...extra });
async function submit(body, expected = 200, token = service.token, headers = {}) {
  const response = await fetch(source.url + '/coordination/services/messages/v1', { method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json', ...headers }, body: JSON.stringify(body) });
  assert.equal(response.status, expected, 'service route admission status');
  const value = await response.json();
  if (expected !== 200 && body.body) assert(!JSON.stringify(value).includes(body.body), 'diagnostics must exclude body');
  assert(!JSON.stringify(value).includes(service.token), 'diagnostics must exclude credential');
  return value.data?.coordination ?? value.data ?? value;
}
const registry = host => JSON.parse(readFileSync(join(host.root, 'coordination', 'registry.json'), 'utf8'));
const journal = () => JSON.parse(readFileSync(join(source.root, 'coordination', 'federation-journal.json'), 'utf8'));
function assertNoRemoteOperation(key) {
  if (!existsSync(join(source.root, 'coordination', 'federation-journal.json'))) return;
  const state = journal();
  const matches = item => item.idempotency_key === key;
  assert(!state.remote_outbox.some(matches), 'refused operation must not enter remote outbox');
  assert(!state.retained.some(matches), 'refused operation must not enter retained journal');
}
async function serviceCli(key, extra = [], expected = 0, recipient = source.session) {
  const bodyFile = join(root, 'cli-body'); privateWrite(bodyFile, 'PRIVATE-SERVICE-BODY-CANARY');
  const args = ['--state-dir', source.root, 'message', 'service-send', '--service', service.id, '--service-generation', service.generation, '--credential-file', service.credential, '--to', recipient, '--body-file', bodyFile, '--idempotency-key', key, '--format', 'json', ...extra];
  return runCli(args, expected);
}
async function managedSend(key) {
  const bodyFile = join(root, 'managed-body'); privateWrite(bodyFile, 'PRIVATE-SERVICE-BODY-CANARY');
  return runCli(['--state-dir', source.root, 'message', 'send', '--from', source.session, '--capability-file', source.capabilityFile, '--to-machine', target.machine, '--to', target.session, '--body-file', bodyFile, '--idempotency-key', key, '--format', 'json']);
}
async function runCli(args, expected = 0) {
  const env = { ...process.env }; for (const key of Object.keys(env)) if (key.startsWith('AGENT_SESSION_')) delete env[key];
  const result = await new Promise((resolve, reject) => { const child = spawn(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] }); let stdout = '', stderr = ''; child.stdout.on('data', data => stdout += data); child.stderr.on('data', data => stderr += data); child.on('error', reject); child.on('exit', code => resolve({ code, stdout, stderr })); });
  assert.equal(result.code, expected, 'unattended CLI exit');
  assert(!result.stdout.includes('PRIVATE-SERVICE-BODY-CANARY')); assert(!result.stderr.includes(service.token));
  const value = JSON.parse(result.stdout); return value.data ?? value;
}
const replyCases = serviceReplyCases({
  root, source, service, origin, serviceEntry, admission, privateWrite, registry, runCli, payload, submit,
});
try {
  hosts.forEach(seed);
  privateWrite(service.credential, service.token);
  privateWrite(service.admission, {
    schema_version: 'agent-session.mailbox-services.v1',
    services: [serviceEntry(service)],
  });
  const server = createServer(async (req, res) => {
    const host = hosts.find(h => req.headers.authorization === `Bearer ${h.relay}`);
    if (!host) { res.writeHead(401); res.end(JSON.stringify({ error: { code: 'unauthorized' } })); return; }
    const url = new URL(req.url, 'http://localhost');
    if (url.pathname === '/api/coordination/peers/v1') {
      if (url.searchParams.has('source_service_id')) {
        serviceDiscoveries++;
        // Change admission after the request arrives but before returning a valid peer.
        if (downgradeOnDiscovery) {
          downgradeOnDiscovery = false;
          admission([{ ...serviceEntry(service), scope: 'board-read-only' }]);
        }
      }
      if (discoveryDenied) { res.writeHead(503); res.end(JSON.stringify({ error: { code: 'remote-messaging-unavailable' } })); return; }
      if (serviceDiscoveryRefusal && url.searchParams.has('source_service_id')) { res.writeHead(serviceDiscoveryRefusal); res.end(JSON.stringify({ error: { code: serviceDiscoveryRefusal === 400 ? 'invalid-request' : 'origin-forbidden', message: 'PRIVATE-RELAY-DIAGNOSTIC-CANARY', details: { token: service.token } } })); return; }
      if (url.searchParams.has('source_service_id')) { assert.equal(url.searchParams.get('source_service_id'), service.id); assert.equal(url.searchParams.get('source_service_generation'), service.generation); } else { assert.equal(url.searchParams.get('source_session_id'), source.session); assert.equal(url.searchParams.get('source_incarnation'), source.incarnation); }
      res.end(JSON.stringify({ schema_version: 'agent-session.remote-peers.v1', peers: hosts.map(h => ({ ...address(h), messaging_supported: true })) })); return;
    }
    assert.equal(url.pathname, '/api/coordination/relay/v1');
    const chunks = []; for await (const chunk of req) chunks.push(chunk);
    const envelope = JSON.parse(Buffer.concat(chunks));
    const sessionOrigin = JSON.stringify(envelope.from) === JSON.stringify(address(source));
    if (oldRelay || (!sessionOrigin && JSON.stringify(envelope.from) !== JSON.stringify(origin()))) { res.writeHead(403); res.end(JSON.stringify({ error: { code: 'origin-forbidden' } })); return; }
    assert.equal(envelope.schema_version, sessionOrigin ? (envelope.forwarding ? 'agent-session.remote-message.v2' : 'agent-session.remote-message.v1') : (envelope.category ? 'agent-session.remote-service-message.v2' : 'agent-session.remote-service-message.v1')); assert.deepEqual(envelope.from, sessionOrigin ? address(source) : origin());
    if (hold) { res.writeHead(503); res.end(JSON.stringify({ error: { code: 'remote-messaging-unavailable' } })); return; }
    const response = await fetch(target.url + '/coordination/messages/receive/v1', { method: 'POST', headers: { Authorization: `Bearer ${target.operator}`, 'X-Agent-Session-Relay-Token': target.ingress, 'Content-Type': 'application/json' }, body: JSON.stringify(envelope) });
    const text = await response.text();
    if (dropOnce && response.ok) { dropOnce = false; res.destroy(); return; }
    res.writeHead(response.status, { 'Content-Type': 'application/json' }); res.end(text);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve)); edge = { server, url: `http://127.0.0.1:${server.address().port}` };
  await Promise.all(hosts.map(host => start(host)));
  heartbeat = setInterval(() => hosts.forEach(host => writeHeartbeat(join(host.root, 'sessions', host.session, 'coordination', 'heartbeat'), `${host.incarnation}:${now()}\n`)), 1000); heartbeat.unref();
  const obsolete = await serviceCli('obsolete-admission-schema', [], 65);
  assert.deepEqual(obsolete.error, {
    code: 'mailbox-service-unauthorized',
    message: 'service submission is not authorized',
    details: { retryable: false, next_action: 'request_service_admission', recovery: { kind: 'operator' } },
  });
  const wrongCredential = randomUUID() + randomUUID();
  for (const attempt of [1, 2, 3]) {
    const refusal = await submit(payload(`obsolete-admission-wrong-credential-${attempt}`), 401, wrongCredential);
    assert.deepEqual(refusal.error, obsolete.error);
  }
  assert.equal(registry(source).messages.length, 0);
  const schemaWarning = await waitFor(
    () => source.stderr.split('\n').find(line => line.startsWith('warning: mailbox-service-admission-schema-unsupported:')),
    'unsupported mailbox admission schema warning on daemon stderr',
    3000,
  );
  assert.equal(schemaWarning, 'warning: mailbox-service-admission-schema-unsupported: unsupported mailbox service admission schema; v2 required. See "Admit a local mailbox service" in the daemon runbook.');
  admission();
  checks.push('obsolete-admission-schema-denied-with-daemon-warning');
  await submit(payload('unknown', { service_id: 'unknown' }), 401);
  await submit(payload('wrong-token'), 401, 'wrong-token');
  await submit(payload('operator-token'), 401, source.operator);
  await submit(payload('session-token'), 401, source.capability);
  await submit(payload('stale-generation', { service_generation: 'old' }), 401);
  await submit(payload('proxy'), 403, service.token, { 'X-Forwarded-For': '127.0.0.1' });
  await submit(payload('hybrid-origin', { source_session_id: source.session }), 400);
  assert.equal(registry(source).messages.length, 0); checks.push('unadmitted-unknown-stale-generation-and-proxy-denied');
  const local = await submit(payload('local-send'));
  const row = registry(source).messages.find(m => m.message_id === local.message_id); assert(row); assert.equal(row.body, 'PRIVATE-SERVICE-BODY-CANARY');
  assert.equal(local.sender.kind, 'service'); assert.equal(local.sender.service_id, service.id); assert(!('session_id' in local.sender));
  assert.equal(local.sender.machine, source.machine);
  const inboxResponse = await fetch(source.url + `/sessions/${source.session}/messages/v1`, { headers: { Authorization: `Bearer ${source.operator}`, 'X-Agent-Session-Capability': source.capability } });
  const inbox = await inboxResponse.json(); assert(!JSON.stringify(inbox).includes('PRIVATE-SERVICE-BODY-CANARY'));
  const showResponse = await fetch(source.url + `/sessions/${source.session}/messages/${local.message_id}/v1`, { headers: { Authorization: `Bearer ${source.operator}`, 'X-Agent-Session-Capability': source.capability } });
  const show = await showResponse.json(); assert.equal(show.data.coordination.body.classification, 'service_message'); assert.equal(show.data.coordination.body.text, row.body);
  assert.equal(show.data.coordination.sender.machine, source.machine);
  const revision = show.data.coordination.revision;
  const reply = await replyCases.postReply(source, local.message_id, revision, 'local-service-reply');
  assert.equal(reply.ok, true, `local service reply must succeed (received ${reply.error?.code ?? 'no error code'})`);
  const localReply = reply.data.coordination;
  const ackReceipt = await replyCases.exerciseLocalPolling(local.message_id, revision, localReply);
  checks.push('local-reply-forms-and-isolated-service-polling');
  assert.equal(local.sender.service_generation, service.generation); assert(!JSON.stringify(local).includes(row.body)); checks.push('explicit-local-service-origin');
  await submit(payload('abbreviated-recipient', { to_session: 'alpha' }), 404);
  assert.equal((await submit(payload('local-send'))).message_id, local.message_id);
  await submit(payload('local-send', { body: 'changed-body' }), 409); checks.push('dedup-and-key-conflict');
  await submit(payload('local-send', { to_machine: target.machine, to_session: target.session }), 409);
  const contentionKey = 'service-lock-contention';
  const release = await holdRegistryLock(source);
  let transient;
  try {
    transient = (await serviceCli(contentionKey, [], 69)).error;
  } finally {
    await release();
  }
  const retried = await serviceCli(contentionKey);
  assert.equal((await serviceCli(contentionKey)).message_id, retried.message_id);
  assert.equal(registry(source).messages.filter(m => m.message_id === retried.message_id).length, 1);
  await submit(payload('empty-body', { body: '' }), 422);
  await submit(payload('oversize', { body: 'x'.repeat(16385) }), 422);
  for (const expires_in of ['0s', '8d']) await submit(payload('expiry-' + expires_in, { expires_in }), 400);
  await submit(payload('control-body', { body: 'private\u0000body' }), 422); await submit(payload('maximum-bounds', { body: 'x'.repeat(16384), expires_in: '7d' })); checks.push('body-and-expiry-bounds');
  await serviceCli('unattended-cli'); admission([]); await serviceCli('cli-denied', [], 65); admission(); checks.push('cli-without-session-environment');
  for (const [status, code, action] of [
    [400, 'mailbox-service-relay-unsupported', 'configure_relay_service_route'],
    [403, 'mailbox-service-relay-forbidden', 'configure_relay_service_admission'],
  ]) {
    serviceDiscoveryRefusal = status;
    const key = `service-route-${status}`;
    const http = await submit(payload(key, { to_machine: target.machine, to_session: target.session }), 503);
    const cli = await serviceCli(key, ['--to-machine', target.machine], 69, target.session);
    assert.equal(http.error.code, code); assert.deepEqual(cli.error, http.error);
    assert.equal(cli.error.details.retryable, false); assert.equal(cli.error.details.next_action, action);
    assert.equal(cli.error.details.recovery.kind, 'operator');
    assert.match(cli.error.message, /AGENT_SESSION_RELAY_URL/);
    assert.match(cli.error.message, /service_id.*service_generation/);
    assert(!JSON.stringify(cli).includes('PRIVATE-RELAY-DIAGNOSTIC-CANARY'));
    assertNoRemoteOperation(key);
    await serviceCli(`local-with-service-route-${status}`);
    const managed = await managedSend(`managed-with-service-route-${status}`);
    await waitFor(() => registry(target).messages.some(m => m.message_id === managed.message_id), 'managed remote send with service route absent');
    const stored = registry(target).messages.find(m => m.message_id === managed.message_id);
    assert.equal(stored.body, 'PRIVATE-SERVICE-BODY-CANARY'); assert(stored.sender_session_id.startsWith('remote:'));
  }
  serviceDiscoveryRefusal = null;
  const cliRemote = await serviceCli('cli-remote-route-restored', ['--to-machine', target.machine], 0, target.session);
  await waitFor(() => registry(target).messages.some(m => m.message_id === cliRemote.message_id), 'remote service CLI after relay admission');
  checks.push('typed-service-relay-route-errors-preserve-managed-remote-and-local-service');
  const remoteSelectors = { to_machine: target.machine, to_session: target.session };
  const denied = {
    code: 'mailbox-service-scope-denied',
    message: 'service scope does not permit mailbox operations',
    details: { retryable: false, next_action: 'request_service_admission', recovery: { kind: 'operator' } },
  };
  const before = registry(source);
  const discoveries = serviceDiscoveries;
  downgradeOnDiscovery = true;
  assert.deepEqual((await submit(payload('downgrade-in-flight', remoteSelectors), 403)).error, denied);
  assertNoRemoteOperation('downgrade-in-flight');
  assert.equal(serviceDiscoveries, discoveries + 1);
  assert.deepEqual((await submit(payload('wrong-on-downgrade'), 401, wrongCredential)).error, obsolete.error);
  for (const [key, selectors] of [
    ['local-send', {}], ['denied-local', {}],
    ['cli-remote-route-restored', remoteSelectors], ['denied-remote', remoteSelectors],
  ]) {
    assert.deepEqual((await submit(payload(key, selectors), 403)).error, denied);
    const args = selectors.to_machine ? ['--to-machine', target.machine] : [];
    assert.deepEqual((await serviceCli(key, args, 65, selectors.to_session)).error, denied);
  }
  assert.equal(serviceDiscoveries, discoveries + 1);
  assertNoRemoteOperation('denied-remote');
  assert.deepEqual(registry(source).messages, before.messages);
  assert.deepEqual(registry(source).receipts, before.receipts);
  await replyCases.exerciseBoardOnly(local.message_id, revision, localReply, denied, ackReceipt);
  const replayed = await serviceCli('cli-remote-route-restored', ['--to-machine', target.machine], 0, target.session);
  assert.equal(replayed.message_id, cliRemote.message_id);
  assert.equal(serviceDiscoveries, discoveries + 1);
  checks.push('board-only-live-downgrade-blocks-mail-including-retries-and-in-flight-send');

  admission([]); await submit(payload('revoked'), 401); await submit(payload('local-send'), 401); admission();
  chmodSync(service.credential, 0o644); await submit(payload('unsafe-credential'), 401); chmodSync(service.credential, 0o600);
  const saved = service.credential; service.credential = join(root, 'symlink-credential'); symlinkSync(saved, service.credential); admission(); await submit(payload('symlink'), 401); service.credential = saved; admission();
  chmodSync(service.admission, 0o644); await submit(payload('unsafe-admission'), 401); chmodSync(service.admission, 0o600); checks.push('revocation-and-unsafe-files');
  const sessionPath = join(source.root, 'sessions', source.session, 'session.json');
  const original = JSON.parse(readFileSync(sessionPath, 'utf8'));
  const schemaCanary = 'PRIVATE-RECIPIENT-SCHEMA-CANARY';
  let fallback;
  try {
    privateWrite(sessionPath, { ...original, schema_version: schemaCanary });
    fallback = (await submit(payload('invalid-recipient-record'), 503)).error;
  } finally {
    privateWrite(sessionPath, original);
  }
  const replacement = structuredClone(original); replacement.runtime.launch_id = randomUUID(); privateWrite(sessionPath, replacement);
  assert.equal((await submit(payload('local-send'))).message_id, local.message_id);
  await submit(payload('stale-local', { expected_recipient_incarnation: source.incarnation }), 409);
  await submit(payload('unready-local'), 503);
  assert.equal(registry(source).messages.filter(m => m.message_id === local.message_id).length, 1); privateWrite(sessionPath, original); checks.push('local-stale-recipient-and-stable-replay');
  for (const [key, selectors] of [
    ['absent-remote-session', { to_machine: target.machine, to_session: 'wrong-recipient' }],
    ['absent-remote-machine', { to_machine: 'wrong-host', to_session: target.session }],
  ]) {
    const rejected = await submit(payload(key, selectors), 422);
    assert.equal(rejected.error.code, 'remote-recipient-not-discovered');
    assert.equal(rejected.error.details.retryable, false);
    assert.equal(rejected.error.details.next_action, 'inspect_submission_contract');
    assert.equal(rejected.error.details.recovery.kind, 'operator');
    assert.match(rejected.error.message, /exact --to session ID and --to-machine/);
    assert.match(rejected.error.message, /message peers/);
    assertNoRemoteOperation(key);
  }
  const cliAbsent = await serviceCli('cli-absent-remote', ['--to-machine', target.machine], 65, 'wrong-recipient');
  assert.equal(cliAbsent.error.code, 'remote-recipient-not-discovered');
  assert.equal(cliAbsent.error.details.retryable, false);
  assert.match(cliAbsent.error.message, /message peers/);
  assertNoRemoteOperation('cli-absent-remote');
  checks.push('absent-remote-address-nonretryable-through-service-http-and-cli');
  discoveryDenied = true;
  const unavailable = await submit(payload('discovery-failure', { to_machine: target.machine, to_session: target.session }), 503);
  assert.equal(unavailable.error.code, 'remote-messaging-unavailable');
  assert.equal(unavailable.error.details.retryable, true);
  assert.equal(unavailable.error.details.next_action, 'retry_same_submission');
  discoveryDenied = false;
  oldRelay = true;
  const incompatibleBody = payload('old-relay', { to_machine: target.machine, to_session: target.session });
  const incompatible = await submit(incompatibleBody);
  await waitFor(async () => (await submit(incompatibleBody)).state === 'rejected', 'old relay rejects retained origin');
  assert(journal().remote_outbox.some(i => i.envelope.message_id === incompatible.message_id && i.state === 'rejected' && i.envelope.body === incompatibleBody.body)); oldRelay = false; checks.push('old-relay-rejection-retains-receipt');
  hold = true;
  const remoteBody = payload('remote-send', { to_machine: target.machine, to_session: target.session });
  const remote = await submit(remoteBody); assert.equal(remote.state, 'queued');
  await waitFor(() => journal().remote_outbox.some(i => i.envelope.message_id === remote.message_id && i.attempts > 0), 'transport failure retained');
  assert.equal((await submit(remoteBody)).message_id, remote.message_id); assert.equal(journal().remote_outbox.filter(i => i.envelope.message_id === remote.message_id).length, 1);
  const conflict = await submit({ ...remoteBody, body: 'changed-remote-body' }, 409);
  assert.equal(conflict.error.code, 'idempotency-key-conflict');
  assert.equal(journal().remote_outbox.filter(i => i.envelope.message_id === remote.message_id).length, 1);
  assert.equal(journal().remote_outbox.find(i => i.envelope.message_id === remote.message_id).envelope.body, remoteBody.body);
  checks.push('remote-changed-retry-conflict-retains-original');
  const queuedEnvelope = journal().remote_outbox.find(i => i.envelope.message_id === remote.message_id).envelope;
  assert.equal(queuedEnvelope.from.machine, source.machine); assert.equal(queuedEnvelope.to.machine, target.machine);
  for (const field of ['machine', 'service_generation']) {
    const tampered = structuredClone(queuedEnvelope); tampered.from[field] = 'tampered';
    const denied = await fetch(edge.url + '/api/coordination/relay/v1', { method: 'POST', headers: { Authorization: `Bearer ${source.relay}`, 'Content-Type': 'application/json' }, body: JSON.stringify(tampered) }); assert.equal(denied.status, 403);
  }
  for (const headers of [{}, { Authorization: `Bearer ${target.operator}`, 'X-Agent-Session-Relay-Token': 'wrong-ingress' }]) {
    const denied = await fetch(target.url + '/coordination/messages/receive/v1', { method: 'POST', headers: { ...headers, 'Content-Type': 'application/json' }, body: JSON.stringify(queuedEnvelope) }); assert.equal(denied.status, 401);
  }
  const hybrid = structuredClone(queuedEnvelope); hybrid.from.session_id = 'fabricated';
  const hybridDenied = await fetch(target.url + '/coordination/messages/receive/v1', { method: 'POST', headers: { Authorization: `Bearer ${target.operator}`, 'X-Agent-Session-Relay-Token': target.ingress, 'Content-Type': 'application/json' }, body: JSON.stringify(hybrid) }); assert.equal(hybridDenied.status, 400);
  const mismatchedSchema = structuredClone(queuedEnvelope); mismatchedSchema.schema_version = 'agent-session.remote-message.v1';
  const mismatchDenied = await fetch(target.url + '/coordination/messages/receive/v1', { method: 'POST', headers: { Authorization: `Bearer ${target.operator}`, 'X-Agent-Session-Relay-Token': target.ingress, 'Content-Type': 'application/json' }, body: JSON.stringify(mismatchedSchema) }); assert.equal(mismatchDenied.status, 422);
  checks.push('source-tuple-tamper-and-unauthorized-ingress-denied');
  hold = false; dropOnce = true;
  await waitFor(() => registry(target).messages.some(m => m.message_id === remote.message_id), 'destination persisted');
  await waitFor(async () => (await submit(remoteBody)).state === 'delivered', 'lost response retry');
  assert.equal(registry(target).messages.filter(m => m.message_id === remote.message_id).length, 1); checks.push('remote-forward-transport-failure-and-response-loss-dedup');
  const remoteShowResponse = await fetch(target.url + `/sessions/${target.session}/messages/${remote.message_id}/v1`, { headers: { Authorization: `Bearer ${target.operator}`, 'X-Agent-Session-Capability': target.capability } });
  assert.equal(remoteShowResponse.status, 200);
  const remoteShow = await remoteShowResponse.json(); assert.equal(remoteShow.data.coordination.sender.machine, source.machine);
  await replyCases.assertReplyRefused(target, remote.message_id, remoteShow.data.coordination.revision,
    'remote-service-reply', 'mailbox-service-reply-route-unsupported');
  checks.push('existing-machine-identity-provenance-preserved');
  const taggedLocal = await serviceCli('tagged-local', ['--category', 'progress']);
  assert.equal(taggedLocal.category, 'progress');assert.equal(taggedLocal.sender.kind, 'service');
  const taggedRemoteBody = payload('tagged-remote', { to_machine: target.machine, to_session: target.session, category: 'handoff' });
  const taggedRemote = await submit(taggedRemoteBody);
  await waitFor(async () => (await submit(taggedRemoteBody)).state === 'delivered', 'tagged service remote delivery');
  assert.equal(registry(target).messages.find(m => m.message_id === taggedRemote.message_id).category, 'handoff');
  const serviceForward = await fetch(source.url + `/sessions/${source.session}/messages/remote/v1`, { method: 'POST', headers: { Authorization: `Bearer ${source.capability}`, 'Content-Type': 'application/json' }, body: JSON.stringify({
    to_machine: target.machine, to_session: target.session, body: '', idempotency_key: 'forward-service', reply_to: null, expires_in: null, reply_revision: null,
    forward: { message: taggedLocal.message_id, if_revision: 1, categories: ['progress'] },
  }) });
  assert.equal(serviceForward.status, 200);
  const serviceCopy = await serviceForward.json();const serviceCopyId = serviceCopy.message_id;
  await waitFor(() => registry(target).messages.some(m => m.message_id === serviceCopyId), 'recipient-forwarded service delivery');
  const serviceShownResponse = await fetch(target.url + `/sessions/${target.session}/messages/${serviceCopyId}/v1`, { headers: { Authorization: `Bearer ${target.operator}`, 'X-Agent-Session-Capability': target.capability } });
  assert.equal(serviceShownResponse.status, 200);
  const serviceShown = (await serviceShownResponse.json()).data.coordination;
  assert.equal(serviceShown.body.classification, 'service_message');
  assert.equal(serviceShown.forwarding.original_sender.service_id, service.id);
  assert.equal(serviceShown.sender.session_id, source.session);assert.equal(serviceShown.category, 'progress');
  checks.push('service-categories-forward-provenance-preserve-authority');
  hold = true; const movedBody = payload('moved-remote', { to_machine: target.machine, to_session: target.session }); const moved = await submit(movedBody);
  const targetPath = join(target.root, 'sessions', target.session, 'session.json'); const changed = JSON.parse(readFileSync(targetPath, 'utf8')); changed.runtime.launch_id = randomUUID(); privateWrite(targetPath, changed);
  hold = false; const fenced = await waitFor(async () => { const value = await submit(movedBody); return ['rejected', 'delivery-unknown'].includes(value.state) ? value : false; }, 'moved recipient fenced');
  assert.equal(fenced.reason, 'session-incarnation-conflict');
  assert(journal().remote_outbox.some(i => i.envelope.message_id === moved.message_id && i.envelope.body === movedBody.body)); assert(!registry(target).messages.some(m => m.message_id === moved.message_id));
  assert.equal((await submit(movedBody)).recipient.session_incarnation, target.incarnation); checks.push('remote-no-retarget-or-queue-loss');
  await stop(source); await start(source, false);
  await serviceCli('local-without-federation');
  const noRoute = await serviceCli('remote-without-federation', ['--to-machine', target.machine], 69, target.session);
  assert.equal(noRoute.error.code, 'mailbox-service-route-missing');
  assert.equal(noRoute.error.details.retryable, false);
  assert.equal(noRoute.error.details.next_action, 'configure_daemon_federation');
  assert.equal(noRoute.error.details.recovery.kind, 'operator');
  for (const setting of ['AGENT_SESSION_RELAY_URL', 'AGENT_SESSION_RELAY_TOKEN', 'AGENT_SESSION_RELAY_INGRESS_TOKEN']) assert(noRoute.error.message.includes(setting));
  assert.match(noRoute.error.message, /daemon.*environment.*restart/);
  checks.push('typed-missing-daemon-federation-preserves-local-service');
  await replyCases.exerciseAdmissionChanges(local.message_id, revision, localReply);
  checks.push('generation-isolation-retirement-replay-and-fail-closed-admission');
  await replyCases.exerciseHyphenatedQuotaRecovery();
  checks.push('quota-recovery-with-hyphenated-service-selectors');
  for (const host of hosts) { assert(!host.stderr.includes(service.token)); assert(!host.stderr.includes('PRIVATE-SERVICE-BODY-CANARY')); }
  assert.equal(source.stderr.split('\n').filter(line => line === schemaWarning).length, 1, 'unsupported admission schema warning count');
  const warnings = source.stderr.split('\n').filter(line => line.startsWith('warning: service-send '));
  assert(!JSON.stringify(fallback).includes(schemaCanary), 'response must exclude recipient schema value');
  for (const canary of [schemaCanary, 'PRIVATE-RELAY-DIAGNOSTIC-CANARY', service.id, service.generation,
    source.session, target.session, source.root, service.credential, contentionKey, 'invalid-recipient-record', 'service-route-403']) {
    assert(!warnings.some(line => line.includes(canary)), 'warning must exclude raw identifiers and error content');
  }
  const serviceRef = 'service_ref=sha256:' + hash(JSON.stringify([service.id, service.generation]));
  const relayWarning = 'warning: service-send code=mailbox-service-relay-forbidden next_action=configure_relay_service_admission ' + serviceRef + ' cause=relay-discovery-forbidden';
  const fallbackWarning = 'warning: service-send code=mailbox-service-unavailable next_action=inspect_submission_contract ' + serviceRef + ' cause=unsupported-session-version';
  assert.deepEqual({
    transient: { code: transient.code, details: transient.details },
    fallback: { code: fallback.code, details: fallback.details },
    warnings,
  }, {
    transient: { code: 'coordination-unavailable', details: { retryable: true, next_action: 'retry_same_submission', recovery: { kind: 'same_idempotency_key' } } },
    fallback: { code: 'mailbox-service-unavailable', details: { retryable: false, next_action: 'inspect_submission_contract', recovery: { kind: 'operator' } } },
    warnings: [relayWarning, relayWarning, fallbackWarning],
  }, 'service-submit lock timeout and daemon diagnostic contract');
  checks.push('service-contention-retry-and-content-free-daemon-warnings');
  console.log(JSON.stringify({ schema_version: 'agent-session.service-mailbox-acceptance.v1', status: 'passed', checks }));
} finally {
  clearInterval(heartbeat); await Promise.all(hosts.map(stop)); if (edge) { edge.server.closeAllConnections(); await new Promise(resolve => edge.server.close(resolve)); } rmSync(root, { recursive: true, force: true });
}
