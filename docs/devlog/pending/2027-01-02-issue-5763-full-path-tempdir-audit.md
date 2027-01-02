## 2027-01-02 - full validation runs the tempdir-leak audit and a parity test guards scoped/full drift
<!-- devlog-id: 2027-01-02-issue-5763-full-path-tempdir-audit -->

### Result

- nils-cli-verification.sh now runs scripts/ci/tempdir-leak-audit.sh with the
  other static audits, and scripts/ci/tests/scoped-full-audit-parity.test.py
  fails when any audit run by nils-cli-scoped-checks.sh is missing from the
  full path (intentional differences listed with a reason) and proves the full
  path fails on a synthetic tempdir-leak violation via a stub fixture

### Why / context

- a FULL-scoped merge skipped the audit the required scoped check enforces,
  letting a failure onto main and blocking the v1.48.0 tag; workflow step names
  claimed the audit was included when the full path did not run it

### Evidence

- python3 scripts/ci/tests/scoped-full-audit-parity.test.py red before the
  change (full path exited 0 past a synthetic static TempDir leak), green
  after; scoped-coverage-ratchet.py is the only documented scoped-only
  exemption

### Links

- <https://github.com/sympoies/nils-cli/issues/5763>
