## 2026-12-23 - Preserve agy login expiry in failed turns
<!-- devlog-id: 2026-12-23-issue-5124-agy-expiry-cause -->

### Result

- A correlated agy executor expiry records the fixed agy_login_expired reason
  in the activity journal and the last-turn view.
- The session board shows the same cause. Its own list of allowed causes dropped
  the new value at first.

### Why / context

- The bridge already proved failure from the executor message and its terminal
  response, but activity recorded an unknown cause.

### Evidence

- The modeled guarded-send and activity validation assertions reproduced the
  missing classification before the fix. Both pass alongside the quoted-answer,
  mailbox receipt, terminal-stop and idle-reload controls.

### Links

- <https://github.com/sympoies/nils-cli/issues/5124>
