## 2026-12-26 - Shorten registry holds for mailbox commits
<!-- devlog-id: 2026-12-26-issue-5196-registry-stamp -->

### Result

- When the broker owners and completion flag stay unchanged, prepare the index
  stamp after releasing the registry lock. Publish it only if both files still
  match. A stale stamp keeps the existing queue check active.

### Why / context

- A sender can wait across successive daemon writes. Syncing the heartbeat
  index inside each write doubled the number of syncs under the lock for a
  change to the stamp alone.

### Evidence

- Injecting 350 ms per sync under the daemon registry lock reproduced a
  two-second wait for both federation and the auth-loss inbox. The final
  holders were only 632 and 603 ms old.

### Links

- <https://github.com/sympoies/nils-cli/issues/5196>
- <https://github.com/sympoies/nils-cli/issues/2517>
