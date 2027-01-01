## 2027-01-01 - Keep JUnit upload failures out of CI results
<!-- devlog-id: 2027-01-01-issue-5012-junit-uploads -->

### Result

- Linux and macOS jobs tolerate JUnit upload failures. Nightly reports name
  missing artifacts and show n/a for incomplete lanes.

### Why / context

- An upload timeout or reset after passing tests could fail an entire merge
  group. Coverage still requires LCOV, and the retry policy still excludes
  failed tests.

### Evidence

- Delivery workflow contracts, nightly tracker fixtures and full validation
  gate fixtures passed, including the missing partition and absent download
  cases.

### Links

- <https://github.com/sympoies/nils-cli/issues/5012>
