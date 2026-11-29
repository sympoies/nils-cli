import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { writeHeartbeat as writeAtomic } from './remote-mailbox-heartbeat.mjs';
import { holdRegistryLock } from './remote-mailbox-registry-contention.mjs';

// Read-modify-write of a host registry as one broker-equivalent commit: the same registry flock
// the broker takes, and an atomic publish so lock-free readers never observe a truncated file.
export async function mutateRegistry(host, mutate, { beforeCommit } = {}) {
  const path = join(host.root, 'coordination', 'registry.json');
  const release = await holdRegistryLock(host);
  try {
    const registry = JSON.parse(readFileSync(path, 'utf8'));
    mutate(registry);
    if (beforeCommit) await beforeCommit();
    writeAtomic(path, JSON.stringify(registry));
  } finally {
    await release();
  }
}
