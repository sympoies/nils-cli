## 2026-12-01 - agent-session: retire the federation journal v1 and registry v2 readers (#3081, #4281)
<!-- devlog-id: 2026-12-01-agent-session-retire-journal-v1-3081 -->

### Result

- A federation journal at the retired v1 schema and a coordination registry at
  the retired v2 schema are refused with federation-journal-retired-shape and
  coordination-registry-retired-shape, naming the shape and leaving the file
  untouched, instead of being read; the audit reader and the send path share
  one supported journal list; the projection reader reports v2 as incompatible
- Registry v1 and v3 and journal v3 (and the v7 label journal that landed
  since) stay: current fence_registry and
  journal_version::select write them; their rows are relabeled current-contract
  with the writer cited
- git-cli worktree removal now refuses with removal-session-registry-incompatible
  when the ownership registry is at a retired or newer schema, instead of
  warning and removing past a possible active binding
- Eight own-compat rows are deleted with their code, docs and tests

### Why / context

- Per-version receipts on seven hosts (#4281) show registry v2 and journal v1 at
  zero everywhere and no producer older than v1.46.0; current writers never
  produce either shape, so only the readers remained

### Evidence

- Red: cargo nextest run -p nils-agent-session --lib retired_v1_journal and
  retired_v2_registry failed (the stores were read; left None right the named
  error). Green: coordination:: tests plus nils-common projection and
  runtime_compat tests, 351 passed; own-compat-audit passes with eight fewer rows

### Links

- <https://github.com/sympoies/nils-cli/issues/4281>
- <https://github.com/sympoies/nils-cli/issues/3081>
