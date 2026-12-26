## 2026-12-26 - forge-cli refuses private names in public repositories
<!-- devlog-id: 2026-12-26-forge-private-terms -->

### Result

- A user-global `[private_terms]` section in the forge-cli config lists names
  that must not be published. `issue` and `pr` create, edit, comment and
  comment-edit, `comment edit`, `pr review`, review-thread replies and
  `pr deliver` stop before any provider call when their text names one, and
  report every matched field, line and term as `private_terms_present`.
- `--allow-private-terms "<reason>"` lets one write through, with a warning and
  a private audit record.

### Why / context

- A plan with private host names was posted to a public issue. The rule against
  it existed, but no tool enforced it.
- The config lists the private repositories and hosts; every other repository
  counts as public, so a missing entry refuses a write instead of leaking a name. An
  invalid section also refuses the write.
- The terms stay in the private user config. The public tool contains none.

### Evidence

- `cargo test -p nils-forge-cli private_terms` covers refusal on every listed
  command with a backend that must not run, a private repository, the override
  and an invalid section.
