## 2026-12-27 - Idle agy sessions can be retired conditionally
<!-- devlog-id: 2026-12-27-issue-5276-agy-idle-delete -->

### Result

- delete --if-idle retires a managed agy session. The bridge holds its idle
  state for the deletion through a separate request, published per launch as
  agy_retire_v1, and the record is removed only after every process below agy
  has ended.

### Why / context

- The existing shell reservation also checks the workspace directory, but a
  cleanup often runs after the worktree is gone. Recorded activity lags the
  bridge, so waiting alone does not prove idle. Sessions started by an older
  bridge are refused until they are stopped and resumed.

### Evidence

- Scripted-provider tests cover the retired session with its workspace removed,
  every refusal, a send during the deletion, late provider work and a worker
  that outlives the teardown. A run with a real agy session is not part of this
  change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5276>
