## 2026-11-30 - agent-session: defer mailbox wakes while clear waits for idle (#4301)
<!-- devlog-id: 2026-11-30-agent-session-clear-defers-wakes-4301 -->

### Result

- clear --wait-idle records a per-session wake deferral under the registry lock
  before it waits and releases it on every exit; no wake notice (queued or
  hook-claimed) is released for that session meanwhile, mail stays unread, and
  one notice is delivered after release

### Why / context

- Mailbox wake notices started new turns while a queued clear waited for idle,
  so queued clears were never reached

### Evidence

- Red (before the gate): cargo nextest run -p nils-agent-session --lib
  wake_deferral failed 5 of 8 (a deferred session still yielded wake
  candidates); Green: wake_deferral plus clear_ tests, 35 passed; stale
  deferral expires at the clear deadline; the clear harness asserts the
  deferral is active while waiting and gone afterwards

### Links

- <https://github.com/sympoies/nils-cli/issues/4301>
