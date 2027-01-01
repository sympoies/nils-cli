## 2027-01-01 - Report GitHub permission refusals on checks and repository writes
<!-- devlog-id: 2027-01-01-forge-permission-refusals-4274 -->

### Result

- Check reads name the documented App permission or say it is unknown. GitHub
  write refusals after a successful repository read point to admin rights.

### Why / context

- A denied workflow lookup could allow a merge. A write 404 could send
  maintainers looking for a repository the command had already read.

### Evidence

- Fake providers reproduced both failures. The focused forge-cli suites passed,
  including rate limits, missing repositories and delete verification.

### Links

- <https://github.com/sympoies/nils-cli/issues/4274>
