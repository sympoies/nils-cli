## 2026-12-21 - Keep empty-admitted Claude prompts moving through ambiguous rendering
<!-- devlog-id: 2026-12-21-claude-composer-positive-mismatch -->

### Result

- Structured Claude prompts retain the empty admission and use joined composer
  rows to refuse observed mismatches. An unreadable post-paste frame reaches
  Enter and waits for provider confirmation.

### Why / context

- Claude word wrapping and terminal padding can hide the full paste after
  admission. Unknown cleanup keeps the existing request key consumed.

### Evidence

- The modeled tmux and synthetic Claude receipt tests cover wrapped rendering,
  a missing post-paste capture with a hook turn, and durable cleanup
  classification.

### Links

- <https://github.com/sympoies/nils-cli/issues/4678>
