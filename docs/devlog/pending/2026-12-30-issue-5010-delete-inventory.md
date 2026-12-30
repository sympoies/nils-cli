## 2026-12-30 - Report skipped PIDs and cgroup population on session deletion
<!-- devlog-id: 2026-12-30-issue-5010-delete-inventory -->

### Result

- Delete receipts list skipped PIDs, reasons, boundary membership and visible
  cgroup members on success and termination refusal.

### Why / context

- An incomplete marker scan can coexist with verified empty scopes. Only fully
  accounted outside skips qualify the warning, and the snapshot grants no
  termination authority.

### Evidence

- The 91 focused deletion and observation tests passed, including fake cgroup
  cases for retained scopes, PID reuse and invisible members.

### Links

- <https://github.com/sympoies/nils-cli/issues/5010>
