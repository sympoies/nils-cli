## 2027-01-02 - Exact agy resume keeps the source conversation's model
<!-- devlog-id: 2027-01-02-issue-5681-agy-resume-model -->

### Result

- An exact-ID agy resume now applies the model its source conversation recorded
  instead of the provider default. The source record supplies the model for a
  stopped session, and a history archive now carries the verified model too, so
  an archived source resumes under the same choice. Sources disagreeing is
  normal, so the resume inherits the model the most recent source that recorded
  one ran under and ignores sources that recorded none; an explicit request still
  outranks every source. A conversation no source recorded a model for reports
  model_source unknown in its result. A model the launch host no longer lists
  refuses the resume with agy-model-unavailable instead of falling back. The agy
  provider design, the session lifecycle runbook and the crate README state the
  inherited choice and both reported outcomes.

### Why / context

- The model was only ever read from the launch environment, so a resume that
  did not repeat AGENT_SESSION_AGY_MODEL silently spent quota on a different
  model than the owner picked, and nothing in the result said so. --model stays
  refused together with --resume because a fresh selector already covers an
  explicit choice and --env still overrides an inherited one. Only the model the
  launch selected and the host verified is archived. A conversation the owner
  never chose a model for still reports whichever model the provider currently
  runs, and archiving that would report a provider default as the owner's own
  choice and refuse the resume once the host retires it.

### Evidence

- Five exact-resume cases failed on the pre-edit baseline while 77 pre-existing
  resume cases passed, and the five review cases failed again on the first
  delivered head; both runs are recorded with test-first-evidence. Two further
  cases landed after the first red run: History resume, which shares the exact
  admission, and a same-ID relaunch case that pins a gap the same-ID path never
  had. After the change all 91 agy::resume_tests cases pass. The strict
  file-size, docs-prose and markdown lint audits and cargo fmt passed. Both
  completion assets were regenerated and syntax-checked.

### Links

- <https://github.com/sympoies/nils-cli/issues/5681>
