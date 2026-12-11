## 2026-12-11 - Retitle-loop test no longer leaks its tempdir
<!-- devlog-id: 2026-12-11-issue-4580-retitle-loop-tempdir-leak -->

### Result

- The
  auto_retitle_loop_refreshes_inventory_instead_of_reusing_the_warm_snapshot
  test seeds a fresh cached shadow observation before starting the loop, so the
  live-inventory view cooldown gate returns before scheduling a detached shadow
  sampler that outlives the tempdir.
- A regression canary polls for .activity.shadow.lock for up to two seconds and
  asserts it never appears, so a reintroduced sampler schedule fails the test
  instead of leaking the fixture directory.

### Why / context

- The loop polls the live inventory, which schedules a detached thread::spawn
  sampler; task.abort() cannot stop it, and it recreates lock and inventory
  files while TempDir drops — class 3 in
  docs/specs/test-temp-directory-policy.md, whose guidance is to not start the
  writer at all.
- The seeded observation omits activity_revision, keeping revision-gated
  projections no-ops, and turns the existing 15-second cooldown gate in
  annotate_for_view into the structural off-switch; the wait-poll canary shape
  mirrors the sibling shadow-file test.

### Evidence

- Pre-fix canary red recorded with test-first-evidence record-failing: nextest
  exit 100 with the assertion showing Some(<session dir>/.activity.shadow.lock)
  versus None.
- Post-fix single-test pass (2.26s including the two-second canary window) and
  tempdir-leak-probe.sh --runs 20 on the target test: 20/20 runs pass with "ok
  — nothing left behind", the issue acceptance criterion.
- Module-scoped probe (-E test(/tmux_read_cache/)): 16/16 pass with no tempdir
  residue.
- Focused delivery-lane checks pass on the final tree (cargo fmt --check; cargo
  clippy -p nils-agent-session --all-targets -- -D warnings); the full
  --local-fast gate was deferred to the merge queue after a long co-tenant
  resource-gate hold. The 20-run acceptance probe was rerun clean on the final
  tree.

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/4580>
- Policy: docs/specs/test-temp-directory-policy.md
