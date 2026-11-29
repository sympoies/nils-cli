## 2026-11-29 - Recover Claude runtimes without a launch checkpoint
<!-- devlog-id: 2026-11-29-claude-failover-credential-wait -->

### Result

- Same-account Claude recovery no longer blocks with
  `launch_generation_missing` for a running runtime that has no launch
  checkpoint. It adopts the published generation for the bound account through
  the existing stop and canonical resume path, once.
- Claude failover with no usable credential waits up to 120 seconds with
  bounded back-off before ending `blocked_no_credential` with reason
  `credential_wait_deadline`.

### Why / context

- A credential rotation stranded sessions even though the new generation was
  already on the host: recovery gave up on its first tick, before polling.

### Evidence

- Fixtures cover a runtime without a checkpoint recovering on an already
  published generation, and failover waiting for a credential that appears or
  never does. Codex failover is unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4222>
- <https://github.com/sympoies/nils-cli/issues/4198>
