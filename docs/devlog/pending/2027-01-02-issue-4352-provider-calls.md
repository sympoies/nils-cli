## 2027-01-02 - Count GitHub attempts in forge-cli JSON envelopes
<!-- devlog-id: 2027-01-02-issue-4352-provider-calls -->

### Result

- Expose per-invocation REST, GraphQL and not-modified counts on success and
  error paths.

### Why / context

- Concurrent inspection can discard a review result after its request has
  already consumed quota.

### Evidence

- The fake provider measured five REST and three GraphQL calls for an approved
  inspection and 42 REST and three GraphQL calls for 20 reply reviews.

### Links

- <https://github.com/sympoies/nils-cli/issues/4352>
