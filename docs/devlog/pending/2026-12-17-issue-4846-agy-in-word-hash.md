## 2026-12-17 - agy scoped approvals accept an in-word hash sign
<!-- devlog-id: 2026-12-17-issue-4846-agy-in-word-hash -->

### Result

- The agy approval splitter refuses `#` only at the start of an unquoted word,
  where the shell starts a comment. `forge-cli issue view owner/repo#1` is
  approved and audited as `forge-cli`.

### Why / context

- A real agy author turn ended on the denial of an unquoted `owner/repo#N`
  argument, which the shell treats as one literal word.

### Evidence

- Unit and fake-provider tests for `owner/repo#N` failed on main and pass now;
  `git log #x`, a bare `#` and `git status # comment` stay refused.

### Links

- <https://github.com/sympoies/nils-cli/issues/4846>
