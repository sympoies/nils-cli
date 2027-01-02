## 2027-01-03 - Specify when a domain handover can close
<!-- devlog-id: 2027-01-03-issue-5638-handover-decisions -->

### Result

- The handover contract defines the last parent approval, mail receipts,
  rollback evidence, guarded deletion and replay after either close. Managed
  access remains disabled.

### Why / context

- A late error can follow a durable decision. A closed pair cannot provide
  fresh counts or a new scan. Deleting the predecessor during rollback would
  prevent either close.

### Evidence

- Compared the contract with the participant routes and the decisions on #5638.
  Verified the local links and anchors in the specification.

### Links

- <https://github.com/sympoies/nils-cli/issues/5638>
