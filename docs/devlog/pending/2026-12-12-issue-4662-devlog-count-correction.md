## 2026-12-12 - correct the #4429 lease gate count to 538/538
<!-- devlog-id: 2026-12-12-issue-4662-devlog-count-correction -->

### Result

- The pending fragment of #4429 (2026-12-12, git-cli push force-with-lease)
  reports 537/537 local-fast git-cli tests, but the retained gate record in
  PR #4660 reports 538/538 at both the feature and repair heads; this entry
  records the correction because a fragment already on the default branch is
  immutable in a PR.

### Why / context

- Review row 4 of #4660, folded by issue #4662: the devlog fragment says
  537/537 while the actual count is 538/538. The review expected the fragment
  to be corrected before merge, but #4660 merged with the stale count, and the
  devlog policy makes merged-branch fragments immutable in a PR, so the
  correction is a new entry.

### Evidence

- The PR #4660 body retains 538/538 at both heads (146aaf649 and 8dfa7371); the
  537 count predates the seventh lease integration test (absent remote ref)
  added in the green phase.

### Links

- <https://github.com/sympoies/nils-cli/issues/4662>
- <https://github.com/sympoies/nils-cli/issues/4429>
- <https://github.com/sympoies/nils-cli/pull/4660>
