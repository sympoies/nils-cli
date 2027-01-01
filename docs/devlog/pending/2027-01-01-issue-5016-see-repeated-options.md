## 2027-01-01 - macos-agent refuses repeated see options that would write implicitly
<!-- devlog-id: 2027-01-01-issue-5016-see-repeated-options -->

### Result

- macos-agent exec now refuses a see capture when a later --mode selects area
  or multi, or when any output option value is blank, even if an earlier value
  of the same option would have been harmless.

### Why / context

- Peekaboo keeps the last value of a repeated option, across aliases, while the
  policy read the first one. The policy now fails closed on any such value
  instead of modelling the upstream parser's order.

### Evidence

- The policy unit test failed first with four admitted forms: two repeated
  --mode spellings and two blank repeated output options. A live macOS check is
  still pending.

### Links

- <https://github.com/sympoies/nils-cli/issues/5016>
