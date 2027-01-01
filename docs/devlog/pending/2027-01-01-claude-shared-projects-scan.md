## 2027-01-01 - Scan shared Claude projects before the first turn
<!-- devlog-id: 2027-01-01-claude-shared-projects-scan -->

### Result

- Account switches, restarts and resumes after a stop reuse the explicit Claude
  ID when a complete scan of an owned group-writable projects directory finds
  no transcript.

### Why / context

- The move destination check rejected shared directories even for a read-only
  lookup. Moves still reject group or world write access.

### Evidence

- The three launch fixtures failed before the repair with a symlink to a 0770
  directory. The transcript-present control kept the resume arguments.

### Links

- <https://github.com/sympoies/nils-cli/issues/5050>
