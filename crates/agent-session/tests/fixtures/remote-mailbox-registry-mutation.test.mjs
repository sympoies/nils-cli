import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { mutateRegistry } from './remote-mailbox-registry-mutation.mjs';

// A broker commit: take the registry flock, read, append a delivered message, publish atomically.
const BROKER_COMMIT = [
  'import fcntl,json,os,sys',
  'root=sys.argv[1]',
  'lock=open(os.path.join(root,"coordination","registry.lock"),"a")',
  'fcntl.flock(lock,fcntl.LOCK_EX)',
  'path=os.path.join(root,"coordination","registry.json")',
  'registry=json.load(open(path))',
  'registry["messages"].append({"message_id":"delivered-during-mutation"})',
  'tmp=path+".broker"',
  'open(tmp,"w").write(json.dumps(registry))',
  'os.rename(tmp,path)',
].join('\n');

export async function assertRegistryMutationSerializedWithBroker() {
  const root = mkdtempSync(join(tmpdir(), 'nils-registry-mutation-'));
  const host = { root };
  const path = join(root, 'coordination', 'registry.json');
  try {
    mkdirSync(join(root, 'coordination'), { recursive: true, mode: 0o700 });
    writeFileSync(path, JSON.stringify({ brokers: { agent: { state: 'ready' } }, messages: [] }), { mode: 0o600 });
    chmodSync(path, 0o600);
    let broker;
    let brokerExited;
    // Deterministic window: the broker commits while the fixture holds its snapshot.
    const startBrokerCommit = async () => {
      broker = spawn('python3', ['-c', BROKER_COMMIT, root], { stdio: 'inherit' });
      brokerExited = new Promise(resolve => broker.once('exit', resolve));
      await delay(500);
    };
    await mutateRegistry(host, registry => { registry.brokers.agent.state = 'stopped'; }, { beforeCommit: startBrokerCommit });
    assert.equal(await brokerExited, 0, 'broker commit must finish once the fixture releases the registry lock');
    const registry = JSON.parse(readFileSync(path, 'utf8'));
    assert.equal(registry.brokers.agent.state, 'stopped', 'fixture mutation was lost');
    assert(registry.messages.some(m => m.message_id === 'delivered-during-mutation'), 'broker-delivered message was dropped by the fixture rewrite');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  test('registry mutation is serialized with broker commits', assertRegistryMutationSerializedWithBroker);
}
