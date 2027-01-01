## 2027-01-01 - Open a managed worktree on an existing branch
<!-- devlog-id: 2027-01-01-git-cli-existing-worktree-branch -->

### Result

- git-cli worktree add --existing checks a local branch against a full commit
  ID or a cached remote-tracking branch. A checkout at an unexpected commit
  stays available for inspection.

### Why / context

- Taking over a pull request can require the exact branch already present
  locally. Reusing the kind and slug keeps the managed path stable and
  preserves the upstream until publication.

### Evidence

- The initial integration test returned unknown-argument for --existing. Local
  repository fixtures cover commit equality, checkout races, same-name
  publication and branch retention after removal.

### Links

- <https://github.com/sympoies/nils-cli/issues/5678>
