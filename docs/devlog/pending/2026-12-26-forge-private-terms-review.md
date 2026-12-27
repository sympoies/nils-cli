## 2026-12-26 - Keep the private terms guard active on config failures and wrapped names
<!-- devlog-id: 2026-12-26-forge-private-terms-review -->

### Result

- forge-cli refuses remote text writes when the global config cannot be read or
  parsed. Wrapped names report their first line.

### Why / context

- A file inspection failure can look like an absent policy, and Markdown
  wrapping can split a name across lines. Missing files and paragraph breaks
  remain distinct.

### Evidence

- The private_terms CLI tests reproduced five false negatives before the fix
  and passed after it.

### Links

- <https://github.com/sympoies/nils-cli/pull/5330>
