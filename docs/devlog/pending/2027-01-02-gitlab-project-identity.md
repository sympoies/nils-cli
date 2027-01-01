## 2027-01-02 - Read protected GitLab project metadata for delivery
<!-- devlog-id: 2027-01-02-gitlab-project-identity -->

### Result

- Allow repo view and repo push-default to read the verified GitLab project and
  show the actor probe in identity explain.

### Why / context

- Default branch delivery needs authenticated metadata for the same host and
  nested project as the Git push.

### Evidence

- Synthetic CLI fixtures cover project binding, redirects, separate push
  permissions and refusal before session lookup.

### Links

- Refs #4902
