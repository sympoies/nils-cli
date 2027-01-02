## 2027-01-02 - Revalidate managed native review reads with GitHub ETags
<!-- devlog-id: 2027-01-02-issue-4352-conditional-reads -->

### Result

- Add private, bounded response storage and audited 304 replay for standalone
  native review reads.

### Why / context

- An unchanged native review can avoid a primary-limit charge only after fresh
  validation within its identity and representation.

### Evidence

- A local HTTPS provider demonstrated that gh exits with status 1 on a 304,
  including when a jq projection is requested.

### Links

- <https://github.com/sympoies/nils-cli/issues/4352>
