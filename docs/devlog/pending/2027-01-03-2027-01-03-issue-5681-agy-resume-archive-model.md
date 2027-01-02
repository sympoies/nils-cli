## 2027-01-03 - Exact agy resume keeps the newest archived model
<!-- devlog-id: 2027-01-03-2027-01-03-issue-5681-agy-resume-archive-model -->

### Result

- A shared history archive now preserves the newest verified agy model together
  with its source timestamp, so an older conversation archived last cannot
  revert an exact-ID resume to the older model.
- A scripted bridge test archives the newer conversation first and the older
  one last, then checks the applied model on exact-ID resume; 92
  agy::resume_tests cases pass.

### Why / context

- First review of #5681 found F1: stop A on a costly model, resume B on a
  cheaper override, archive B then A; the shared history key replaced B's file
  with A's and exact resume silently selected A.

### Evidence

- The new reverse-archive case failed on `0efc722c` at its model assertion:
  left `fixture-configured`, right `fixture-other`. The red run is recorded with
  `test-first-evidence` before the production change.
- After the change `agy::resume_tests` passes 92 of 92, `agy::` library tests
  308 of 308 and `provider_history::` library tests 169 of 169. `cargo fmt --all
  -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, the
  strict file-size audit and the strict docs-prose audit pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/5681>
