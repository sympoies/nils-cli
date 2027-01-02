## 2027-01-03 - Raise full-validation Linux test and macOS partition 1 timeouts
<!-- devlog-id: 2027-01-03-raise-full-validation-timeouts-2693 -->

### Result

- Raised the full-validation Linux `test` job limit from 66 to 90 minutes and
  gave macOS partition 1 a 90-minute limit on every event (keeping partition 2
  and `macos_plain_cache` at 60 minutes).
- Updated `scripts/ci/tests/delivery-workflow.test.py`,
  `docs/runbooks/delivery-and-releases.md`, and
  `docs/specs/workspace-ci-entrypoint-inventory-v1.md` to match.

### Why / context

- Recent Linux full-validation `test` runs passed in 62m38s (53297249719) and
  62m13s (53308681354) and timed out at 66 minutes in daily run 53147426684 and
  release-candidate run 53316717236 (~71 minutes estimated).
- macOS partition 1 timed out at 60 minutes on daily runs 53147426684 and
  53297249719 because only `merge_group` runs previously received 90 minutes.

### Evidence

- Focused checks: `scripts/ci/tests/delivery-workflow.test.py` (red before
  workflow edit, green after), workflow YAML validation, docs audits, and
  `devlog-check.py`.

### Links

- Refs #2693
