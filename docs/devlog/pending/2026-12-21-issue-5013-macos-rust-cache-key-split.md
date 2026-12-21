## 2026-12-21 - Split the inert macOS rust-cache keys
<!-- devlog-id: 2026-12-21-issue-5013-macos-rust-cache-key-split -->

### Result

- The plain and instrumented macOS runs now resolve to distinct rust-cache
  namespaces, and the Linux and self-hosted rules are unchanged.
- A contract test fails when any rust-cache step pairs a key input with a
  shared-key, and the runbook no longer claims the seat restores hosted caches.
- The mailbox workflow now hashes the same environment as the warmer, so it can
  actually restore the namespace it names.

### Why / context

- rust-cache reads its key input only when shared-key is unset, so the nextest
  and llvm-cov split both macOS steps described never reached the cache key.
- Both variants wrote one namespace and rust-cache never overwrites a key, so
  whichever run saved first decided the dependency set the other restored.
- rust-cache also folds every CARGO/CC/CFLAGS/CXX/CMAKE/RUST variable into its
  restore key, so naming the namespace is not enough: a workflow that omits the
  warmer's `CARGO_BUILD_JOBS` hashes a different key and never hits.

### Evidence

- The split-namespace assertion failed on the pre-change workflow heads and
  passes after it; actionlint and the docs audits are clean.
- Reversing the partition branches and dropping the mailbox variable each turn
  exactly one contract test red, so both invariants are pinned.

### Links

- <https://github.com/sympoies/nils-cli/issues/5013>

### Follow-ups

- Whether the self-hosted seat can hold a cache of its own stays open on #4860
  as a host decision.
