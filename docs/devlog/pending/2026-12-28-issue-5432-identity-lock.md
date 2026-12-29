## 2026-12-28 - Verify different forge identities side by side
<!-- devlog-id: 2026-12-28-issue-5432-identity-lock -->

### Result

- Processes that verify different identities no longer wait for one host-wide
  lock. The first byte of the verification key picks one of 256 lock files.

### Why / context

- A GitHub App profile is verified per repository, and each verification takes
  about 2.5 seconds. A job that read 19 repositories in parallel spent 45
  seconds in that queue. A lock per key was rejected: the key contains the
  credential, App tokens change every hour and lock files are never pruned.

### Evidence

- A test with four identities and a gh shim failed on the old lock and passes
  now. The existing test for one shared check per identity still passes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5432>
