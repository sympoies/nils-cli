## 2027-01-01 - Specify reversible domain handover
<!-- devlog-id: 2027-01-01-issue-5638-domain-handover -->

### Result

- Defined the proposed managed forms of transfer and parent change, including
  cross-machine proof and one-use rollback.

### Why / context

- A launch role cannot prove current authority. Forwarding also rejects a prior
  participant across incarnations, so return evidence must survive the first
  transfer.
- A failed resume can leave mail at a broker that differs from the session
  record. Check both before binding. Require parentless endpoints because
  the native cycle check stops at a remote parent.

### Evidence

- Inspected the forwarding reincarnation and successor-authored transfer
  assertions and traced the native parent writer and stopped proof.

### Links

- <https://github.com/sympoies/nils-cli/issues/5638>
