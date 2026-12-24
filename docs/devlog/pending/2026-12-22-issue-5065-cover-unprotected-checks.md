## 2026-12-22 - Cover the four unprotected merge, freeze, and marker checks
<!-- devlog-id: 2026-12-22-issue-5065-cover-unprotected-checks -->

### Result

- Regression protection for the four production checks the audit found
  unprotected: the `pr merge` refusals for draft PRs and non-default bases, the
  `repo freeze end` `--issue` disambiguation, and the `turn/start` manual-input
  marker gate. Three validation kinds also pin their DATA exit code.

### Why / context

- Each check guarded a destructive or stateful operation with no test
  protecting it; a silent regression would have gone unnoticed. Every new
  assertion was proven to fail with its production check disabled before being
  kept.

### Evidence

- Red demonstrations for all four checks captured locally (merge proceeded,
  freeze closed, expired marker accepted while the check was disabled), then
  restored; a review-repair demonstration additionally flipped the marker
  gate's holder-gone admit-the-turn branch to a refusal and showed the new
  admission assertion fail, then restored it; targeted tests and the
  local-fast checks entrypoint pass on the PR branch.

### Links

- <https://github.com/sympoies/nils-cli/issues/5065>
