## 2026-12-19 - seed the service-mailbox quota mailbox under the registry lock
<!-- devlog-id: 2026-12-19-seed-the-service-mailbox-quota-mailbox-under-the-registry-lock-18f297e2b6e86948-4b5dc -->

### Result

- The service-mailbox acceptance quota-recovery seed (fullInboxRefusal in
  service-mailbox-replies.mjs) now writes coordination/registry.json while
  holding the daemon registry.lock flock (holdRegistryLock), so the daemon
  locked load -> save notification cycles can no longer clobber the seeded
  mailbox and swallow the quota-exceeded refusal.

### Why / context

- fullInboxRefusal seeded 255 extra messages by writing registry.json directly
  while the daemon notification loop repeatedly performed locked load -> mutate
  -> save cycles on the same file; a cycle that loaded the pre-seed registry
  and saved after the fixture write overwrote the seed (lost update), so the
  quota probe was admitted and
  service_mailbox_preserves_existing_machine_identity flaked on loaded macOS
  merge-group runners.

### Evidence

- Teeth check: with the recipient-quota threshold neutered, the fixed fixture
  still fails at the quota assertion (probe admitted).
- 20/20 consecutive fixture passes under load emulation (8 CPU burners on the
  pinned cores) with the CI-equivalent clean provider environment.
- Targeted test passed locally:
  `cargo test -p nils-agent-session --test service_mailbox`
  (service_mailbox_preserves_existing_machine_identity). The full
  finish-line gate (`nils-cli-checks-entrypoint.sh --local-fast`) was stopped
  at the 08:50Z gate cap while still running and is delegated to PR CI.

### Links

- sympoies/nils-cli#4447
