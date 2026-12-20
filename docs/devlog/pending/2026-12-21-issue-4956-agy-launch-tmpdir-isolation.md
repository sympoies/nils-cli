## 2026-12-21 - agent-session: pin agy_launch fixture away from host .agents
<!-- devlog-id: 2026-12-21-issue-4956-agy-launch-tmpdir-isolation -->

### Result

- Added agy_launch regression test
  launch_admits_a_checkout_under_a_home_carrying_agents and refactored
  git_checkout into a path-taking git_checkout_at helper; the suite passes
  under both TMPDIR=/tmp and a contaminated TMPDIR under a fake home carrying
  .agents.

### Why / context

- #4956 reported agy_launch failing when the temp root resolved under a home
  with .agents. On current main verify_workspace stops the ancestor walk at the
  first .git, so a git-checkout fixture is already isolated from host
  customizations; the new test pins that contract so a regression cannot
  silently reintroduce the host dependence.

### Evidence

- cargo test -p nils-agent-session --test agy_launch: 38 passed with
  TMPDIR=/tmp and 38 passed with TMPDIR under a fake home containing
  .agents/hooks.json; nils-cli-checks-entrypoint.sh --local-fast passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4956>
