## 2026-12-25 - forge-cli starts one manual GitLab job at a fenced commit
<!-- devlog-id: 2026-12-25-issue-5125-gitlab-start-job -->

### Result

- forge-cli run start-job starts one named manual job of one existing GitLab
  pipeline. It requires the expected commit, reads the job again right before
  the write, and sends the start request at most once. An unknown result is
  settled by one read.

### Why / context

- GitLab runs a finished job again through the same play request, so repeating
  a start with an unknown result can deploy twice. GitLab also answers 403
  alike for a protected environment, a protected ref and a missing permission,
  and it marks every manual deployment as blocked, so only
  pending_approval_count shows a missing approval. The jobs API has no
  environment, so it is read from the deployment record.

### Evidence

- Tested with fixtures only: the start-job integration and unit tests, plus the
  built command through glab 1.133.0 against a local fake server, with one
  start request for each answer. No live GitLab job was started.

### Links

- <https://github.com/sympoies/nils-cli/issues/5125>
