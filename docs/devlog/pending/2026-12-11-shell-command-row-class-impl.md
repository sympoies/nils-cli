## 2026-12-11 - agent-session classifies Claude shell-escape rows as shell_command (#4623)
<!-- devlog-id: 2026-12-11-shell-command-row-class-impl -->

### Result

- Claude bash-input and bash-stdout/bash-stderr rows are now history rows with
  row_class shell_command and the closed shell_command object, in forward,
  latest/older and incremental paging and as the card last_message
- The live path no longer emits these rows as human prompt events, and neither
  row becomes last_prompt; the single change is behind row_classes::human_text
- Malformed or lookalike markup and Codex rows keep their previous behavior;
  the busy-session enqueue remains a documented gap

### Why / context

- Consumers received raw harness tags as human prompts; the contract was frozen
  by PR 4625

### Evidence

- Red run recorded before the fix: 5 of 7 new tests failed on the shell_command
  assertions. Green: focused nextest run passes; file-size audit passes with no
  baselined file grown

### Links

- <https://github.com/sympoies/nils-cli/issues/4623>

### Follow-ups

- last-prompt markers record a shell command as '! cmd' and can surface as
  last_prompt only in untagged older transcripts; left as a documented gap
