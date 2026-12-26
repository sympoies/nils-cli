## 2026-12-26 - Keep the conversations of dropped continuity links
<!-- devlog-id: 2026-12-26-dropped-continuity-links-5266 -->

### Result

- After a switch back to an earlier conversation, a session still knows the
  conversations whose links that switch dropped. `archive import` and
  `archive reconcile` treat them as owned.

### Why / context

- The relay refuses a chain that enters one conversation twice, so a switch back
  drops links. After A, B, C and back to B, nothing named A any more.
- The dropped ids have their own record field, `provider_continuity_dropped`,
  because the relay contract fixes the keys of `provider_continuity`. The field
  has at most 16 ids and counts only together with a valid chain.

### Evidence

- Three tests failed before the change: the earlier conversations, the bound, and
  an `archive import` that counted the transcript of A as unowned.

### Links

- <https://github.com/sympoies/nils-cli/issues/5266>
