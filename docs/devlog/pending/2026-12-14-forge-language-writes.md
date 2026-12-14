## 2026-12-14 - Enforce the user language policy on forge-cli provider writes
<!-- devlog-id: 2026-12-14-forge-language-writes -->

### Result

- Issue and PR create, edit and comment, and pr review now stop a language
  mismatch before any provider call; --allow-language-mismatch lets one
  intentional write through and records the reason.

### Why / context

- Agents wrote non-English prose in English-only repositories and only prose
  policy covered it.

### Evidence

- Integration tests cover the seven surfaces, precedence, fences, bypass and
  audit neutrality.

### Links

- <https://github.com/sympoies/nils-cli/issues/4628>
