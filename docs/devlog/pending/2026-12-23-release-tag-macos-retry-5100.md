## 2026-12-23 - Retry a missed macOS partition on release tags
<!-- devlog-id: 2026-12-23-release-tag-macos-retry-5100 -->

### Result

- Full validation on a stable release tag gives a macOS partition that no
  runner took one retry on the other pool, as on main. The release validation
  gate accepts that recovered run from the final gate of the exact run attempt
  and commit.
- The Linux full-validation test job limit is 66 minutes instead of 56.

### Why / context

- A release tag had no retry, so one hosted capacity miss failed the release.
  GitHub reports a recovered run as failed to the calling workflow, so the plan
  change alone would not have released.
- The release PR check wait does not bound the Linux job, because the job never
  runs on a pull request.

### Evidence

- The real retry-plan script and the release gate failed their new tests before
  the change and pass after it. Failed tests, pull requests, pre-release tags
  and cancelled runs stay refused.
- The limit uses the slowest setup (18m58s) and test stage (36m16s) of 34
  passed jobs, plus 10 minutes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5100>

### Follow-ups

- Confirm the self-hosted retry on the first release tag that misses hosted
  capacity.
