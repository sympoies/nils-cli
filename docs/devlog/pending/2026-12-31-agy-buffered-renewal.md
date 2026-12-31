## 2026-12-31 - Drain buffered agy updates before login reload
<!-- devlog-id: 2026-12-31-agy-buffered-renewal -->

### Result

- Recovery waits for a buffered late frame before sending session/close, even
  when renewal is already visible.

### Why / context

- The read ending a turn can leave a partial update in the underlying buffer
  before frame assembly starts. A close response can then interrupt the update.

### Evidence

- With the renewal visible on the first check, the same synthetic fixture
  exposed premature close on main at b671a53c and on the integration branch.

### Links

- <https://github.com/sympoies/nils-cli/pull/5600>
