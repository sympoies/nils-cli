## 2026-12-10 - Keep scope-header test attributes off module bodies
<!-- devlog-id: 2026-12-10-issue-4570-nested-mod-insertion -->

### Result

- forge-cli test-change detection no longer lets a test attribute on a
  scope-header line (#[cfg(test)] mod tests {) leak into the module body:
  inserting a nested mod before an existing declaration no longer moves its row
  and reports a false deleted-test, and a plain first fn inside such a module
  block is no longer keyed as a test.
- The detector version rises from 2 to 3, first shipping in 1.46.17:
  confirmations published under detector 2 stop being valid after that release,
  as the admission contract requires; the digest input format is unchanged.

### Why / context

- PR #4562 inserted a nested mod next to an existing #[path]-annotated module
  declaration and the detector reported deleted-test:tests::modexact_lookup;
  although no test was removed; the attribute of the enclosing module was
  consumed by the wrong declaration.

### Evidence

- Two regression tests in the detector suite failed before the change (the
  false deleted-test:tests::modexact_lookup; row and a phantom
  deleted-test:tests::helper row) and pass after it; the full detector suite
  (83 tests) and the repository local-fast gate (2588 tests) pass unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4570>
