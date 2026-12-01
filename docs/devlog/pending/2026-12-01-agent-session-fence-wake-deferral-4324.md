## 2026-12-01 - agent-session: keep wake deferrals in a side file (#4324)
<!-- devlog-id: 2026-12-01-agent-session-fence-wake-deferral-4324 -->

### Result

- A `clear --wait-idle` wake deferral now lives in
  `coordination/wake-deferrals.json` (atomic write, own lock, lock-free read)
  instead of the registry, and `lock_registry` overlays it onto the in-memory
  registry. A registry saved by a binary that predates deferrals can no longer
  drop it, and the registry version is never raised, so no older binary or
  hook is refused

### Why / context

- Registry does not preserve unknown fields, so an older saver released the
  wakes a clear was deferring; a registry fence would have refused every older
  binary, hooks included, for the whole window. The registry JSON keeps a
  best-effort mirror for 1.46.4 and 1.46.5 hooks, never read back as truth

### Evidence

- Test: cargo nextest run -p nils-agent-session --lib wake_deferral. A
  deferral survives a registry saved with the field stripped, a stale mirror
  never resurrects a released deferral, and the stored version stays v1 while
  one is active

### Links

- <https://github.com/sympoies/nils-cli/issues/4324>
