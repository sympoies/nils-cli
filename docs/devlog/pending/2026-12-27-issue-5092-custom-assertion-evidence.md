## 2026-12-27 - Custom Rust assertion messages and Node assertions count as failing evidence
<!-- devlog-id: 2026-12-27-issue-5092-custom-assertion-evidence -->

### Result

- `test-first-evidence record-failing` accepts the `AssertionError
  [ERR_ASSERTION]:` line of Node, a TAP failure with the assertion name and
  code, and a Rust panic whose message the author states in
  `--expected-failure` for the test in `--test-name`. It refuses output in
  which that test passed.

### Why / context

- A Rust assertion with a custom message prints the same form as `expect` or
  `panic!` in setup code, so output alone cannot separate them. The statement
  of the author does, without a new flag or record field. `unwrap` panics stay
  refused even when stated.

### Evidence

- Four new integration tests failed before the change and pass after it. Real
  `node --test` and libtest output was also recorded with the built binary.

### Links

- <https://github.com/sympoies/nils-cli/issues/5092>
