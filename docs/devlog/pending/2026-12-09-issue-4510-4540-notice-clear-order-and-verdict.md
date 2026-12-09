## 2026-12-09 - agent-session native notice survives either clear hook order and reports a mounted module truthfully
<!-- devlog-id: 2026-12-09-issue-4510-4540-notice-clear-order-and-verdict -->

### Result

- The notice module ignores a session.end for a conversation other than the
  bound one, so a clear that reports the old end after the new start no longer
  overwrites the fresh binding with unavailable
- The module also rebinds from its own poll when the provider session id
  changes, so recovery does not depend on the host raising a second
  session.start
- A Claude notice refused for a mounted module that is not ready (an older
  module build, a rebinding conversation) reports native_module attached true
  with the real readiness reason and code notice-native-unavailable instead of
  attached false and unrecorded

### Why / context

- The #4511 end handler cancelled the timer and wrote unavailable for any end;
  the host reports the ended conversation id and a clear can deliver it after
  the new start (#4510)
- The compiled-module pin in readiness makes every incarnation launched before
  a module change fail binding, and the refusal then reported it as not
  attached, which made a caller skip its own wake path (#4540); sessions
  launched before 1.46.14 stay non-native until relaunched

### Evidence

- Tier A: the clear lifecycle test (start-before-end) and the mounted-not-ready
  refusal test failed red before the fix and pass after
- End-before-start, start-before-end and end-only orders each end bound to the
  new provider session; a stale older-incarnation attach.json never affects the
  current incarnation

### Links

- <https://github.com/sympoies/nils-cli/issues/4510>
- <https://github.com/sympoies/nils-cli/issues/4540>
