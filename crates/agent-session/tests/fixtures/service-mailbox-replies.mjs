// Local service reply acceptance. The parent fixture owns private roots and daemons.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { chmodSync, existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { holdRegistryLock } from './remote-mailbox-registry-contention.mjs';

export function serviceReplyCases({
  root, source, service, origin, serviceEntry, admission, privateWrite, registry, runCli, payload, submit,
}) {
  const replyBody = 'synthetic reply';
  async function postReply(host, parent, revision, key) {
    const result = await fetch(host.url + `/sessions/${host.session}/messages/${parent}/reply/v1`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${host.operator}`,
        'X-Agent-Session-Capability': host.capability,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({ body: replyBody, if_revision: revision, idempotency_key: key }),
    });
    return result.json();
  }
  async function poll(principal, path = '', { query = {}, ack, expectedStatus, token = principal.token, headers = {} } = {}) {
    const selector = new URLSearchParams({ service_id: principal.id, service_generation: principal.generation, ...query });
    const result = await fetch(source.url + '/coordination/services/messages' + path + '/v1?' + selector, {
      method: ack ? 'POST' : 'GET',
      headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json', ...headers },
      body: ack ? JSON.stringify(ack) : undefined,
    });
    if (expectedStatus) assert.equal(result.status, expectedStatus);
    const value = await result.json();
    assert(!JSON.stringify(value).includes(principal.token), 'service token leaked into the response');
    return value;
  }
  function replyCli(host, command, parent, key, flags = [], expected = 0) {
    const bodyFile = join(root, 'session-reply-body');
    privateWrite(bodyFile, replyBody);
    return runCli(['--state-dir', host.root, 'message', command,
      ...(command === 'reply' ? ['--session', host.session, '--message', parent] :
        ['--from', host.session, '--reply-to', parent]),
      '--capability-file', host.capabilityFile, '--body-file', bodyFile,
      '--idempotency-key', key, '--format', 'json', ...flags], expected);
  }
  function readServiceCli(principal, operation, flags = [], expected = 0) {
    return runCli(['--state-dir', source.root, 'message', 'service-' + operation,
      '--service', principal.id, '--service-generation', principal.generation,
      '--credential-file', principal.credential, '--format', 'json', ...flags], expected);
  }
  function parentMarker(host, parent) {
    return registry(host).messages.find(message => message.message_id === parent).reply_sent_at_epoch;
  }
  async function assertReplyRefused(host, parent, revision, key, code) {
    const before = registry(host);
    const result = await postReply(host, parent, revision, key);
    assert.equal(result.error?.code, code, 'reply refusal');
    const after = registry(host);
    assert.deepEqual(after.messages, before.messages, 'refusal must preserve the parent and mailbox');
    assert.deepEqual(after.receipts, before.receipts, 'refusal must not create a receipt');
    const path = join(host.root, 'coordination', 'federation-journal.json');
    if (existsSync(path)) {
      const journal = JSON.parse(readFileSync(path, 'utf8'));
      assert(![...journal.remote_outbox, ...journal.retained].some(item => item.idempotency_key === key));
    }
  }
  async function exerciseLocalPolling(parent, revision, httpReply) {
    const second = {
      id: 'second-reporter', generation: 'generation-1',
      token: randomUUID() + randomUUID(), credential: join(root, 'second-service-credential'),
    };
    privateWrite(second.credential, second.token);
    admission([serviceEntry(service), serviceEntry(second)]);
    const recipient = { kind: 'service', ...origin() };
    assert.deepEqual(httpReply.recipient, recipient);
    assert.equal(httpReply.reply_to, parent);
    assert(parentMarker(source, parent), 'parent reply marker');
    assert.equal((await postReply(source, parent, revision, 'local-service-reply')).data.coordination.message_id, httpReply.message_id);

    const sent = await replyCli(source, 'send', parent, 'send-service-reply');
    assert.deepEqual(sent.recipient, recipient);
    assert.equal(sent.reply_to, parent);
    const replied = await replyCli(source, 'reply', parent, 'cli-service-reply', ['--if-revision', String(revision)]);
    assert.deepEqual(replied.recipient, recipient);
    assert.equal(replied.reply_to, parent);
    assert.equal((await replyCli(source, 'send', parent, 'send-service-reply')).message_id, sent.message_id);
    assert(!httpReply.notification);
    assert(Object.values(registry(source).notifications).every(value => value.target_session_id === source.session));

    const page = (await poll(service, '', { query: { state: 'unread', limit: 1 } })).data.coordination;
    assert.equal(page.messages.length, 1);
    assert.deepEqual(page.messages[0].recipient, recipient);
    assert(!('body' in page.messages[0]));
    assert.equal(typeof page.next_cursor, 'string');
    const next = (await poll(service, '', { query: { state: 'unread', limit: 1, cursor: page.next_cursor } })).data.coordination;
    assert.notEqual(next.messages[0].message_id, page.messages[0].message_id);
    assert.equal((await poll(second)).data.coordination.messages.length, 0);
    assert.equal((await poll(second, '', { query: { state: 'unread', limit: 1, cursor: page.next_cursor } })).error.code, 'cursor-invalid');
    assert.equal((await poll(second, '/' + sent.message_id)).error.code, 'message-not-found');
    assert.equal((await poll(second, '/' + sent.message_id + '/ack', { ack: { if_revision: 1, idempotency_key: 'foreign-ack' } })).error.code, 'message-not-found');
    assert.equal((await poll(service, '', { token: source.operator })).error.code, 'mailbox-service-unauthorized');
    assert.equal((await poll(service, '', { token: source.capability })).error.code, 'mailbox-service-unauthorized');
    assert.equal((await poll(service, '', { headers: { 'X-Forwarded-For': '127.0.0.1' } })).error.code, 'mailbox-service-forbidden');
    await assertReplyRefused(source, parent, revision - 1, 'stale-service-reply', 'message-revision-conflict');

    const shown = (await poll(service, '/' + sent.message_id)).data.coordination;
    assert.deepEqual(shown.body, { classification: 'peer_message', text: replyBody });
    assert.equal(shown.state, 'read');
    assert.equal(shown.revision, sent.revision + 1);
    const ack = { if_revision: shown.revision, idempotency_key: 'service-ack-fixture' };
    const ackPath = '/' + shown.message_id + '/ack';
    assert.equal((await poll(service, ackPath, { ack: { ...ack, if_revision: sent.revision } })).error.code, 'message-revision-conflict');
    const acknowledged = (await poll(service, ackPath, { ack })).data.coordination;
    assert.equal(acknowledged.state, 'acknowledged');
    assert(!('body' in acknowledged));
    assert.deepEqual((await poll(service, ackPath, { ack })).data.coordination, acknowledged);
    assert.equal((await poll(service, ackPath, { ack: { ...ack, if_revision: acknowledged.revision } })).error.code, 'idempotency-key-reused');
    const cliInbox = await readServiceCli(service, 'inbox', ['--state', 'unread']);
    assert.deepEqual(cliInbox.messages.map(row => row.message_id).sort(), [httpReply.message_id, replied.message_id].sort());
    const cliShown = await readServiceCli(service, 'show', ['--message', replied.message_id]);
    assert.deepEqual(cliShown.body, { classification: 'peer_message', text: replyBody });
    const cliAck = await readServiceCli(service, 'ack', ['--message', replied.message_id, '--if-revision', String(cliShown.revision), '--idempotency-key', 'cli-service-ack']);
    assert.equal(cliAck.state, 'acknowledged');
    privateWrite(second.credential, service.token);
    assert.equal((await poll(second, '', { token: service.token })).error.code, 'mailbox-service-unauthorized');
    assert.equal((await poll(service)).error.code, 'mailbox-service-unauthorized');
    admission();
    return { ack, ackPath, ackId: shown.message_id };
  }
  async function exerciseBoardOnly(parent, revision, previousReply, denied, { ack, ackPath, ackId }) {
    const before = registry(source);
    const unread = previousReply.message_id;
    for (const [operation, path, options, flags] of [
      ['inbox', '', {}, []],
      ['show', '/' + unread, {}, ['--message', unread]],
      ['ack', '/' + unread + '/ack', { ack: { if_revision: previousReply.revision, idempotency_key: 'new-ack' } },
        ['--message', unread, '--if-revision', String(previousReply.revision), '--idempotency-key', 'new-ack']],
      ['ack', ackPath, { ack },
        ['--message', ackId, '--if-revision', String(ack.if_revision), '--idempotency-key', ack.idempotency_key]],
    ]) {
      assert.deepEqual((await poll(service, path, { ...options, expectedStatus: 403 })).error, denied);
      assert.deepEqual((await readServiceCli(service, operation, flags, 65)).error, denied);
    }
    assert.deepEqual((await postReply(source, parent, revision, 'local-service-reply')).data.coordination, previousReply);
    const refusal = {
      code: 'mailbox-service-recipient-scope-denied',
      message: 'service recipient no longer accepts mail',
      details: { retryable: false },
    };
    assert.deepEqual((await postReply(source, parent, revision, 'after-downgrade')).error, refusal);
    assert.deepEqual((await replyCli(source, 'send', parent, 'new-send-reply', [], 65)).error, refusal);
    assert.deepEqual((await replyCli(source, 'reply', parent, 'new-cli-reply', ['--if-revision', String(revision)], 65)).error, refusal);
    const after = registry(source);
    assert.deepEqual(after.messages, before.messages);
    assert.deepEqual(after.receipts, before.receipts);

    admission([{ ...serviceEntry(service), scope: 'mailbox' }]);
    const restored = (await postReply(source, parent, revision, 'after-downgrade')).data.coordination;
    const page = (await poll(service, '', { query: { state: 'unread' } })).data.coordination;
    assert.deepEqual(page.messages.map(row => row.message_id).sort(), [unread, restored.message_id].sort());
  }

  async function exerciseAdmissionChanges(parent, revision, previousReply) {
    const replacement = {
      ...service, generation: 'generation-2', token: randomUUID() + randomUUID(),
      credential: join(root, 'replacement-service-credential'),
    };
    privateWrite(replacement.credential, replacement.token);
    const unanswered = await submit(payload('lifecycle-refusal-parent'));
    assert.equal(parentMarker(source, unanswered.message_id), undefined);
    admission([]);
    await assertReplyRefused(source, unanswered.message_id, unanswered.revision, 'unadmitted-reply', 'mailbox-service-recipient-unadmitted');
    admission([serviceEntry(replacement)]);
    await assertReplyRefused(source, unanswered.message_id, unanswered.revision, 'conflicting-reply', 'mailbox-service-recipient-generation-conflict');
    assert.equal((await poll(service)).error.code, 'mailbox-service-unauthorized');
    assert.equal((await poll(replacement)).data.coordination.messages.length, 0);
    assert.equal((await postReply(source, parent, revision, 'local-service-reply')).data.coordination.message_id, previousReply.message_id);
    assert.equal((await poll(replacement)).data.coordination.messages.length, 0);

    const retired = [{ service_id: service.id, service_generation: service.generation }];
    admission([], retired);
    await assertReplyRefused(source, unanswered.message_id, unanswered.revision, 'retired-reply', 'mailbox-service-recipient-retired');
    admission([serviceEntry(replacement)], retired);
    await assertReplyRefused(source, unanswered.message_id, unanswered.revision, 'retained-marker-reply', 'mailbox-service-recipient-retired');

    chmodSync(service.admission, 0o644);
    await assertReplyRefused(source, unanswered.message_id, unanswered.revision, 'unreadable-admission-reply', 'mailbox-service-unavailable');
    assert.equal((await poll(replacement)).error.code, 'mailbox-service-unavailable');
    admission([serviceEntry(service)], retired);
    await assertReplyRefused(source, unanswered.message_id, unanswered.revision, 'invalid-admission-reply', 'mailbox-service-unavailable');
    admission([serviceEntry(replacement)], retired);
    const freshParent = await submit(payload('replacement-generation-parent', { service_generation: replacement.generation }), 200, replacement.token);
    const freshReply = (await postReply(source, freshParent.message_id, freshParent.revision, 'replacement-generation-reply')).data.coordination;
    assert.equal(freshReply.recipient.service_generation, replacement.generation);
    assert.equal((await poll(replacement)).data.coordination.messages[0].message_id, freshReply.message_id);
    assert.equal((await poll(service)).error.code, 'mailbox-service-unauthorized');
    await exerciseQuotaRecovery(replacement, freshParent, freshReply);
  }

  async function fullInboxRefusal(parent, firstReply) {
    const limit = 256;
    // The daemon repeats locked load -> mutate -> save registry cycles (its
    // notification loop saves under registry.lock). Seed under the same lock
    // so a cycle that loaded the pre-seed registry cannot save over the seed
    // and swallow the quota refusal. Release before the reply POST.
    const release = await holdRegistryLock(source);
    try {
      const stored = registry(source);
      const seed = stored.messages.find(message => message.message_id === firstReply.message_id);
      // Seed older, still-live mail so pair rate limits do not mask the quota.
      for (let i = 1; i < limit; i++) {
        stored.messages.push({
          ...seed, message_id: randomUUID(),
          created_at_epoch: seed.created_at_epoch - 61,
          created_at_epoch_millis: seed.created_at_epoch_millis - 61_000,
        });
      }
      privateWrite(join(source.root, 'coordination', 'registry.json'), stored);
    } finally {
      await release();
    }

    const { error } = await postReply(source, parent.message_id, parent.revision, 'service-quota-reply');
    assert.equal(error.code, 'quota-exceeded');
    assert.equal(error.details.quota, 'recipient-messages');
    assert.equal(error.details.count, limit);
    assert.equal(error.details.limit, limit);
    return error;
  }

  async function exerciseQuotaRecovery(principal, parent, firstReply) {
    const error = await fullInboxRefusal(parent, firstReply);
    const { recovery } = error.details;
    const scope = `--service=${principal.id} --service-generation=${principal.generation} --credential-file <credential-file>`;
    assert(recovery.inbox_unread.includes(`message service-inbox ${scope} --state unread`), 'unread quota recovery must use the admitted service credential');
    assert(recovery.inbox_read.includes(`message service-inbox ${scope} --state read`));
    assert(recovery.show.includes(`message service-show ${scope} --message <message-id>`));
    assert(recovery.ack.includes(`message service-ack ${scope} --message <message-id> --if-revision <returned-revision> --idempotency-key <unique-key>`));
    assert.match(error.message, /message service-show.*message service-ack/);
    assert(!JSON.stringify(error).includes(principal.token));
    assert(!JSON.stringify(error).includes(principal.credential));
  }

  async function exerciseHyphenatedQuotaRecovery() {
    const principal = {
      id: '-reporter', generation: '-generation-2',
      token: randomUUID() + randomUUID(), credential: join(root, 'hyphenated-service-credential'),
    };
    privateWrite(principal.credential, principal.token);
    admission([serviceEntry(principal)]);
    const parent = await submit(payload('hyphenated-quota-parent', {
      service_id: principal.id, service_generation: principal.generation,
    }), 200, principal.token);
    const firstReply = (await postReply(source, parent.message_id, parent.revision, 'hyphenated-quota-reply')).data.coordination;
    const { details: { recovery } } = await fullInboxRefusal(parent, firstReply);
    const values = {
      '<credential-file>': principal.credential,
      '<message-id>': firstReply.message_id,
      '<returned-revision>': String(firstReply.revision),
      '<unique-key>': 'hyphenated-quota-ack',
    };
    const args = recovery.ack.split(' ').slice(1).map(arg => values[arg] ?? arg);
    const acknowledged = await runCli(['--state-dir', source.root, ...args]);
    assert.equal(acknowledged.message_id, firstReply.message_id);
    assert.equal(acknowledged.state, 'acknowledged');
  }

  return { postReply, assertReplyRefused, exerciseBoardOnly, exerciseLocalPolling, exerciseAdmissionChanges, exerciseHyphenatedQuotaRecovery };
}
