# Forge identity policy v1

Canonical shared contract for `forge-cli`, `git-cli`, `semantic-commit`, and the
`nils-common::git` runners. Phase 1 selects a configurable principal's identity,
refuses ambiguity or mismatch, and records private metadata. It does not provide
credential isolation from processes with the same operating-system privileges.

## Policy discovery and launch interface

The policy is `${XDG_CONFIG_HOME:-$HOME/.config}/forge-cli/identity.toml`.
When absent, existing behavior remains unchanged. An optional root-level
`activation = "asserted-only"` also leaves ordinary managed API, Git transport,
and commit behavior unchanged when `FORGE_IDENTITY_PRINCIPAL` is **absent**.
This applies to every provider and repository; no target selection, credential
probe, identity override, or identity audit runs in that case. `identity explain`
and `doctor` report `enforced: false`. An empty, invalid, or unknown asserted
principal still activates enforcement and refuses; an asserted principal has no
unmatched-target fallback. The default (omitted, or `activation = "always"`)
retains Phase 1 strict enforcement whenever the file exists. Policy parsing and
validation always run before the activation decision, so malformed policy still
refuses even with no principal assertion. This is a trusted-launcher rollout
choice, not isolation from processes with the same operating-system privileges.
Unreadable or malformed policy
refuses protected operations. Pure local Git inspection does not load credentials.

A launcher supplies `FORGE_IDENTITY_PRINCIPAL` as a stable configured principal ID
selected from the session's starting principal/role. Optional
`FORGE_IDENTITY_SESSION` supplies a metadata-only opaque launch reference for audit.
These variables contain no credentials. Phase 1 consumes this launcher assertion;
it does **not** authenticate an environment string or bind it to `agent-session`.
Phase 2 owns authenticated owner/role registration, inheritance, resume, and expiry.
No account, device, operating-system login, or principal role is inferred.

Principals can represent contributors, coordinators, reviewers, and other service
roles. They have explicitly listed profiles. Rules cannot assign profiles outside
that principal's list. No implicit principal or cross-principal delegation exists.

## Strict TOML schema

`version = 1` is required. Unknown fields, unsupported versions, malformed target
keys, missing references, duplicate rule IDs, and invalid selectors refuse.
Repository keys are lowercase `host/owner/repository`; GitLab keys may include
nested groups as `host/group/subgroup/project`. Organization keys are `host/owner`
for GitHub and `host/group[/subgroup...]` for GitLab. An organization key matches
only the immediate parent namespace of a project: `host/group` does not match a
project at `host/group/subgroup/project`; that project is matched by
`host/group/subgroup`. Hosts have no userinfo, port,
scheme, or path. The GitHub SSH hostname alias canonicalizes to the API hostname.
Lowercase self-hosted GitLab authorities must be listed in the root `gitlab_hosts` setting;
`gitlab.com` is recognized without configuration. An unknown self-hosted authority
reports that `gitlab_hosts` must be configured. Configuration contains metadata and
credential **reference names**, never tokens or private keys.

```toml
version = 1
gitlab_hosts = ["gitlab.example.invalid"]

[credentials.contributor]
kind = "gh_user"
user = "example-contributor"

[profiles.contributor]
expected_login = "example-contributor"
credential = "contributor"
commit_name = "Example Contributor"
commit_email = "contributor@example.invalid"
signing_fingerprint = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
operations = ["api_read", "api_write", "git_read", "git_push", "commit"]

[principals.contributor]
profiles = ["contributor"]
default_profile = "contributor"
default_repositories = ["github.com/example/default"]

[[rules]]
id = "contributor-project"
principal = "contributor"
repo = "github.com/example/project"
profile = "contributor"
```

The example is illustrative metadata; configure actual authorized credentials and
signers outside the repository. `gh_user` retrieves the named stored account with
`gh auth token --hostname HOST --user USER`, with inherited token overrides removed.
`kind = "env"` instead requires `name = "CONFIGURED_CREDENTIAL_REFERENCE"`; the
credential owner supplies that reference through the existing credential backend.
Neither kind changes credential storage, mints tokens, or switches gh accounts;
`kind = "github_app"` is the one credential that mints its own token (below).

### GitLab sessions

Declare the self-hosted server in the root `gitlab_hosts` list. Bind the human
profile to a credential for that exact host and set its `expected_login` to the
GitLab username. For example, add the following credential to the policy above
and reference `lab` from a separate profile for the GitLab project.

```toml
[credentials.lab]
kind = "glab_session"
host = "gitlab.example.invalid"
```

The required `host` is canonical and must be listed or equal to `gitlab.com`.
Selection rejects `env`, `gh_user` and `github_app` on GitLab and rejects a
`glab_session` on GitHub or a different GitLab host before reading credentials.
A provider or session host mismatch returns `identity_credential_host_mismatch`.
A GitHub App on the wrong host retains `identity_app_host_mismatch`.

For SSH-shaped remotes, commits and project metadata, the resolver reads
`glab config get token --host HOST` through a private pipe with inherited host
and token overrides removed. A missing or expired session requires authenticating
the expected account with `glab auth login --hostname HOST`. There is no automatic
refresh or fallback. HTTPS Git remotes require the same profile binding and use
the trusted Git credential helper's token for both verification and transport.
SSH remotes use the verified session over HTTPS in the Git child only. The pinned
helper supplies `oauth2` as the Git username. Stored remotes and signing
requirements stay unchanged. Use the canonical HTTPS clone URL ending in
`.git` when the server redirects shorter remote URLs. Protected Git transport
refuses redirects.

The actor probe compares `username` from `GET https://HOST/api/v4/user` with
`expected_login`. It uses curl with a bearer header on standard input, a shared
deadline, bounded output and the system trust store. A missing curl, TLS failure,
redirect, invalid response or mismatched actor refuses the operation. There is
no custom CA setting or insecure mode. Only audited verification can be reused,
and the cache distinguishes providers.

### Credential kind forward compatibility

A policy is shared by every toolchain version on a host, so a credential whose `kind`
this version does not know (a kind added later) is accepted at parse time and kept
without checking its other keys. Only selecting it for an operation refuses, with
`identity_credential_kind_unsupported` naming the credential and its kind. Principals
and profiles on known credentials keep working. This relaxes only the `kind` value:
unknown keys inside a known kind, and inside every other table, still refuse, so a
typo is never silently ignored. A `kind` that is missing, not a string, or not an
identifier is invalid.

`identity_policy_invalid` from a parse failure carries the failing table and key and a
reason category (for example "profiles.account-a: unknown field `commit_nmae`"), never
a value or a source line. Failures of the cross-reference checks after parsing stay
bare.

### GitHub review-handoff publishers

The optional `review_handoff_publishers` table configures publication
verification independently of credential selection. The reader uses the entry
for the exact GitHub `host/owner/repository` regardless of the viewing
principal or identity activation mode.

```toml
[review_handoff_publishers."github.com/example/project"]
repository_id = "R_EXAMPLE"
require = false
user_actor_ids = [102]

[[review_handoff_publishers."github.com/example/project".allow]]
actor_id = 101
app_id = 201
```

Pin the repository's GraphQL node ID. Configure one or both publisher types
using GitHub REST numeric IDs.

- For a direct user comment, list the author's positive `user.id` once in
  `user_actor_ids`. GitHub must report `user.type` as `User` and
  `performed_via_github_app` as explicitly null. A missing field cannot
  establish user publication.
- For an App-attributed comment, each `allow` row must match both `actor_id`
  and `app_id`, even if the author is also listed in `user_actor_ids`.

Only list publishers independently verified as trusted for that repository.
A pin authorizes unedited ledger comments before chain parsing, including
during merge checks. The reader does not recheck membership. Remove a pin
when the publisher loses authority. The reader matches the comment ID, body
and timestamps across GraphQL and REST. A login or `[bot]` suffix alone
grants no such trust.

**Rollout order.** Upgrade every reader that reads the installed policy
before adding a `user_actor_ids` entry, and remove every `user_actor_ids`
entry before downgrading any reader. A reader built without this change
rejects the whole identity policy with `identity_policy_invalid` when it
encounters the unknown field. The failure is not limited to handoff
inspection or to the pinned repository: every policy read on that host
fails, including tools that share the policy contract.

By default, unavailable provenance is reported by inspection and ordinary ledger
admission continues. Set `require = true` only after every retained record on
the affected handoff ledgers can be verified. A configured requirement refuses
an unverifiable retained record with `review_publisher_unavailable` (exit 69).
The table lives in the installed identity policy. Repository files and
provider comment bodies cannot grant publisher authority.

### GitHub App installation credentials

```toml
[credentials.background_read]
kind = "github_app"
host = "github.com"                     # optional; this is the default
app_id = 123456
owner = "example-org"
installation_id = 7890123
private_key_file = "/absolute/path/to/app-key.pem"  # or relative: "app-keys/monitor.pem"
operations = ["api_read", "git_read"]   # optional; this is the default
```

One `github_app` credential describes exactly one App installation. Several Apps
or owners are several credentials; the existing principal, profile and rule
selection picks the credential for a target.

- `app_id` and `installation_id` are positive integers; `owner` is the account the
  App is installed on; `host` is the GitHub host of the installation, in canonical
  form (lowercase, no scheme, port or path) and never a GitLab host. A target owned
  by another account, or a scope with no owner (host-wide cross-repository reads),
  refuses with `identity_app_owner_mismatch`; a target on another host, including a
  GitLab target, refuses with `identity_app_host_mismatch`. Both happen before any
  provider call, so the App's JWT is only ever sent to its own host.
- `private_key_file` is an absolute path, or a path relative to the directory
  that contains the policy file (for example `app-keys/monitor.pem` next to
  `identity.toml`), so one policy can be deployed to hosts whose home directories
  differ. There is no `~` or environment-variable expansion. Policy validation
  rejects an empty value, `.`, or any `..` component with `identity_policy_invalid`.
  For an empty value or `.`, the error names the credential and field even if
  no profile selects that credential.
- For relative paths, selection and each signing read resolve the key's parent
  directory and the policy directory to canonical paths. The parent must be the
  policy directory or one of its descendants. Directory symlinks within that
  boundary and a symlink to the policy directory are allowed. A link outside
  the boundary returns `identity_policy_invalid` only for the selected credential.
  So does a policy directory that resolves elsewhere after the first selection.
  The signing read opens the key relative to the checked directory descriptor
  so replacing a directory with a symlink cannot redirect the open. Absolute
  paths have no policy-directory restriction.
- The resolved key path names a regular file (not a symlink) owned by the current
  user, readable, with no group or world access (mode `0600`).
  Policy parsing validates only the credential's shape, so a host where the key is
  not materialized still serves every other principal. The file's metadata (never
  its content) is checked when the credential is selected for an operation, and
  again on the opened file when it is read to sign. A missing key or directory,
  non-regular file or group/world-accessible file refuses that operation with
  `identity_app_key_unusable`.
- There is no environment-variable key source, because a multi-line PEM in the
  environment leaks to child processes.
- `operations` defaults to `api_read` and `git_read`. A matching App profile
  may list only operations that its credential allows. Its `commit_name`,
  `commit_email` and `signing_fingerprint` remain required.
- To allow comment creation, include `comment_write` in both operation lists.
  Only a `github_app` credential and its matching profiles may declare it.
  The principal and rule selection stays the same. Each App request is
  classified separately, including reads within a write command. Only
  `POST repos/{owner}/{repo}/issues/{number}/comments` on the selected
  repository qualifies. This includes pull request conversation comments.
  Edits, deletes, review submissions, thread replies, merges, GraphQL mutations,
  pushes and commits remain denied. An unclassified request is an `api_write`
  and fails with `identity_operation_denied`.
- **Rollout order.** Upgrade every host that reads the policy before adding
  `comment_write`. Older readers reject the entire policy when they encounter
  an unknown operation. The top-level fields and publisher entries stay unchanged.

Build feature. RS256 signing is behind the off-by-default `github-app` cargo
feature of `nils-common`, enabled by `forge-cli` and `github-app-cli`, so other
dependents do not compile the crypto backend. A binary built without it refuses a
mint with `identity_app_unsupported_build`; a still-valid cached token is used
without it.

Token flow. nils-cli signs a short-lived RS256 JWT (`iss` = App id, `iat` back-dated
60 seconds, `exp` nine minutes after issue) with the key file and exchanges it at
`POST /app/installations/{installation_id}/access_tokens` (`api.github.com`, or
`https://HOST/api/v3` for an Enterprise host). The exchange runs `curl -q`
with the JWT on its standard input, so the JWT is never an argument or an
environment value, with HTTPS only (`--proto =https`), no redirects
(`--max-redirs 0`), `--suppress-connect-headers`, a 20 second limit, the shared
probe deadline and an output cap. `SSLKEYLOGFILE`, `CURL_CA_BUNDLE`,
`SSL_CERT_FILE`, `SSL_CERT_DIR` and `CURL_HOME` are removed from its environment, so
the trust store comes from the system; proxy variables stay operator-owned.

The installation token then follows the same path as an `env` credential: the actor is
verified as `<app_slug>[bot]` with installation coverage of the repository, `gh`
receives it in `GH_TOKEN` (or `GH_ENTERPRISE_TOKEN`), and Git receives it through
the pinned `FORGE_IDENTITY_TOKEN` helper. An HTTPS `git_read` uses this token
rather than a system credential helper.

Cache. The installation token is cached in
`$XDG_STATE_HOME/forge-cli/app-tokens/<digest>.json` (directory `0700`, file `0600`,
written atomically, opened without following symlinks, ownership and mode
rechecked on read; the digest hides the App and installation identifiers). It
is reused until fewer than five minutes remain before `expires_at`, then
minted again. An advisory lock per entry makes concurrent processes mint once.
When the provider rejects a cached token with HTTP 401 during actor verification,
the entry is replaced once; a freshly minted token that fails is not retried. The
key, the JWT and the token are never logged, audited or placed in an argument,
and protected child output is redacted of the token.

Read tokens retain installation-wide repository coverage. For a credential
that allows `comment_write`, the client first reads the installation grants
and requests only read access to those resources. It rejects any read token
with a non-read permission. Comment tokens use a separate cache entry per
repository and request only `issues: write` on that one repository. The
response must confirm that scope. Implicit read-only metadata is allowed.
No write token can serve a read or a Git operation.

Failures are typed. An exchange the provider rejects, or a missing `curl`, reports
`identity_app_token_unavailable` with a bounded cause (HTTP status class, no
provider body); 429 and 5xx are retryable and other statuses are not. A rate
limit reports `github_rate_limited` naming the App slug, not a user. There is no
fallback to another credential or principal in either direction.

A profile has exactly one actor form: `expected_login`, or `expected_app_id` plus
`app_slug`. An App profile verifies its public App ID, the credential's GraphQL
viewer as the corresponding bot, and installation-token coverage of the target
repository. An installation credential without proven coverage refuses. Human
credentials verify the authenticated `/user` login. Permission failures propagate;
no alternate profile or active-account fallback occurs.

`commit_name`, `commit_email`, `signing_fingerprint`, `credential`, and nonempty
`operations` are required on every profile. OpenPGP signing fingerprints contain
40 or 64 hexadecimal characters. Signing requires a usable local secret signing
key matching that exact fingerprint. API reads/writes and Git transport do not
require the signer; `doctor` checks both credential and signing readiness.

## Unasserted non-interactive runs

Optional root-level `unasserted_noninteractive = "allow" | "warn" | "deny"`
(default `warn`). It applies only to the `activation = "asserted-only"`
pass-through, where no principal is asserted.

- Non-interactive: stdin or stdout is not a TTY, or `INVOCATION_ID`,
  `GITHUB_ACTIONS` or `AGENT_SESSION_ID` is set. Interactive runs are never affected.
- `warn`: one stderr line per process names the fix (set `FORGE_IDENTITY_PRINCIPAL`,
  or set `unasserted_noninteractive = "allow"` to keep the shared default account
  on purpose), an audit record is appended, and the run continues. A failed audit
  append does not fail the run; a typed, secret-free warning reports the audit error.
- `deny`: the audit record is appended and the run refuses with
  `identity_unasserted_noninteractive` (DATA, exit 65) carrying the same fix text.
- `allow`: silent.
- Audit volume: at most one record per caller (argv0 and parent) per hour, tracked
  by a stamp file under `forge-cli/unasserted-callers` in the state root; the
  warning itself prints once per process. The decision is local and adds no
  identity probe or provider call. Accepted scope: the cap holds for sequential runs;
  parallel first runs of one caller can each record before the stamp exists, and under
  `deny` the generic refusal record is uncapped (each is a real refusal). Neither can
  grow the trail without bound, because the audit file itself is size-bounded (see
  Diagnostics and audit).
- The record's `outcome` is `unasserted_noninteractive_warned` or
  `unasserted_noninteractive_denied`. It holds only `caller.argv0` and
  `caller.parent` (base names), never environment values, tokens or paths.
- A run that asserts a principal, including the shared account's own, is unaffected,
  as are `identity explain`, `identity doctor`, `git-cli transport` and raw `gh` callers.

## Authenticated launch binding

`require_session_binding = true` opts managed calls into the authenticated launch
contract. Its default is false, preserving the Phase 1 assertion behavior. When
true it takes precedence over `activation = "asserted-only"`: removing the
principal assertion cannot disable the required binding. Missing policy still
preserves ordinary behavior.

Configure principal selection independently from repository/profile rules:

```toml
require_session_binding = true

[[launch_rules]]
id = "operator-default"
initiator = "operator"
principal = "contributor"

[[launch_rules]]
id = "operator-review"
initiator = "operator"
role = "reviewer"
principal = "reviewer"
```

This fragment belongs to a complete version 1 policy with the referenced
principals/profiles/credentials configured. Identifiers and accounts are
configuration, not built-in role mappings. A matching explicit role rule wins
over the initiator's rule without a role. A rule without a role is the explicit
default for that initiator. No match or multiple matches at the chosen precedence
refuse, even when they select the same principal.

An operator CLI launch supplies `agent-session start --forge-initiator ID` and an
optional `--role ROLE`. The immutable `lineage.forge_context` stores initiator and
role. Managed children authenticate their parent broker, inherit the initiator,
and record their explicitly assigned role; they cannot replace the initiator.
An authenticated managed `--no-parent` start preserves the initiator only when
the new lineage root carries a role; a role-less root started by a managed
session has no binding, so a bound role-less root always comes from a
non-session launcher. Roles are never inherited. Resume and adoption
preserve the original context.

An operator launcher may additionally request `--attest-role` with both flags
to record `attested_role` for that session. The broker projects this optional
field only from immutable launch context; it must equal the session's role.
Managed callers cannot request it, and child launches clear it even when the
child chooses the same ordinary role or starts a new lineage root. Existing
immutable bindings without the field remain valid and carry no attested role.
A consumer requiring operator-attested role authority must match this field;
existing identity launch-rule matching continues to use the ordinary launch
context and does not turn a role label into a privileged attestation.

Each resolver calls `agent-session broker identity --session ID --format json`
under the caller's probe deadline. The producer verifies the private session
capability, live heartbeat/registry and current runtime incarnation. The consumer
requires exact session/incarnation agreement with its managed environment.
`FORGE_IDENTITY_PRINCIPAL`, when present, is only an assertion and must equal the
mapped principal. Selection then uses all existing repository/profile/actor and
signer checks. Missing, stale or conflicting bindings refuse before credential
lookup. `FORGE_IDENTITY_AGENT_SESSION_BIN` selects the broker executable for
configured installations and fixtures.

`identity explain` includes the authenticated root/parent/current session,
initiator, role and matched launch rule under `selection.session_binding` without
reading forge credentials or writing an audit. Managed operation audits record
this launch provenance, the mapped principal and the asserted principal separately;
ambiguity retains the available launch context even without a selected principal.
Policy digest identifies the configuration used for each decision.

This is a same-operating-system-user trusted-launcher contract. It creates no
credential isolation or cross-principal delegation. Existing sessions without a
launch context must be relaunched before enabling required binding.

The runtime command owner must preserve the managed session ID, incarnation and
capability reference and assert through this projection. Generic HTTP session
creation refuses supplied forge launch context: authenticating an HTTP caller
does not verify its asserted initiator or role. Console roots and bound child
forwarding require a separately implemented, verified launch-owner protocol;
forwarding context to generic HTTP creation fails closed. These counterpart
changes are separate rollout work; this repository implements the local producer
and shared forge/git consumer only.

## Resolution

Resolve **within the starting principal**:

1. Exact repository rule.
2. Organization rule.
3. Managed-path rule.
4. Explicit principal default, only for `default_repositories`.

Each rule has `id`, `principal`, `profile`, and exactly one of `repo`, `org`, or
`path`. Path rules additionally require a nonempty `repositories` allowlist and
an existing absolute canonical filesystem path; symlink aliases and noncanonical
spellings refuse during policy validation. A linked worktree uses the source checkout identified
by its Git common directory, rather than the runtime worktree directory.

Multiple matching rules at the selected precedence refuse, including duplicates
that select the same profile. A matching path rule whose repository allowlist or
profile disagrees with a remote rule refuses. Repository rules deliberately
override organization profiles. Profile operation permissions apply after
selection; denial never falls through to a less-specific profile.

API targets come from explicit provider host/repository context and constructed
backend requests. A backend request with conflicting targets refuses. Opaque
GraphQL node mutations remain bound to their typed repository invocation.
Cross-repository reads (`inbox list/status/next` and `activity commits/events/summary`)
without `--repo` select the starting principal's sole distinct profile. Multiple
profiles refuse with `identity_target_ambiguous`, candidate profile IDs, and guidance
to pass `--repo owner/repo` or choose a principal with one profile. A repository
in the current checkout does not scope these reads. The selected profile must allow
`api_read`. The target host must be declared by a repository, organization, or path
allowlist rule for that principal and profile, or by its default repositories when
that profile is the default. These host declarations apply outside a checkout;
an undeclared host refuses with `identity_repository_unknown` before credential
lookup or actor probing. Credentials and actors are verified as usual. Host-only audit targets
omit `repo`, and App coverage checks apply only to concrete repository targets.
With `--repo`, these commands use normal repository and managed-path rules.

Organization-level API calls — `forge-cli repo list --org <org>`, `search` queries
carrying an `org:<org>` qualifier without `--repo`, `forge-cli org hook ...`, and
GitHub organization webhooks — use an organization target (`Target::organization`,
audited as `host/ORG/`), which makes the organization the identity owner. A search
query naming different organizations refuses with `identity_target_ambiguous`. It may
authorize `api_read` and `api_write`, but only through an `org` rule for that
organization: a repository rule, a managed-path rule (refused with
`identity_path_conflict`, since its allowlist never names the organization), and a
principal default repository never match it; an organization no rule covers refuses
with `identity_org_uncovered`.

A selected App profile is refused with `identity_org_app_unsupported` for `api_write`,
because an installation token has no organization-level write authority; for `api_read`
the organization is the owner the App owner check binds to, and no installation-coverage
probe applies. Credentials and actors are verified as usual.

`search issues/prs/refs-to` and `activity feed` always use their repository context,
including a remote-derived repository when `--repo` is absent. Inbox provider and
query threads preserve the invocation's identity scope. Inbox cache reads and
writes are disabled under managed identity because existing snapshots have no
principal/profile binding. Repository bootstrap
continues to refuse under policy; it has no root-bootstrap identity contract. An explicit API target may be used outside a checkout. If Git
checkout metadata is present but cannot resolve, the operation refuses rather than
ignoring managed-path rules. The local file-backed provider remains local.

On GitLab, `repo view` and `repo push-default` may read project metadata with
`api_read` permission. The only repository request is
`GET https://HOST/api/v4/projects/<encoded-full-path>`, using the actor probe's
verified credential and bounded HTTPS transport. The resolver builds the URL
from the policy target and ignores glab API host and protocol settings. It
rejects redirects and checks the returned project URL and full namespace,
including nested groups, before delivery. Failed project requests such as
redirects return `identity_gitlab_project_unavailable`. The push separately
requires `git_push`.

Other protected GitLab API calls, including merge requests, issues,
labels, pipelines, GraphQL and bootstrap, refuse with `identity_provider_unsupported`.
No protected API request runs through glab. GitHub rate-limit fallback and
queued writes do not apply to GitLab.

Git transport resolves the actual selected remote or explicit URL and uses
`pushurl` for pushes. Multiple URLs refuse with candidate repository coordinates
or positions for URLs that cannot be safely displayed. Authoring selects `branch.pushRemote`,
then `remote.pushDefault`, then `branch.remote`, or a sole configured remote.
For a detached HEAD, authoring selects `remote.pushDefault` or a sole configured
remote. When no authoring remote is selected and multiple remotes are configured,
the refusal identifies the candidates and the configuration used to select one.
Probe failures do not select a remote.
Both commit diagnostics use that same authoring selection; an explicit `--remote`
(including `--remote origin`) selects that remote instead. Unknown or ambiguous
repositories/principals refuse.

### Read fallback

A principal may declare `read_fallback = "<principal-id>"`, naming a second principal
that serves its `api_read` calls once when the provider rate-limits the primary
credential. The policy never ships a mapping; each fallback is declared by the policy
owner.

```toml
[principals.contributor]
profiles = ["contributor"]
default_profile = "contributor"
default_repositories = ["github.com/example/default"]
read_fallback = "reader"
```

Validation refuses (`identity_policy_invalid`) a fallback that names its own
principal, an unknown principal, or a principal that has a `read_fallback` of its own,
so a call makes at most one hop and chains or cycles cannot be configured. It also
refuses a fallback whose profiles use only credentials the primary's profiles already
use, because a fallback must be a distinct credential with its own budget. Credentials
are compared by what they authenticate as (the `gh_user` user, the `env` name, or the
App host and id), not by the id they are declared under.

`Policy::resolve_read_fallback(principal, target, path)` resolves the fallback through
the normal rules for the target, always for `api_read`. It returns nothing, and the
caller keeps the original error, when no fallback is configured, no rule covers the
target for the fallback principal, or the profile selected for the fallback uses the
same credential as the primary's selection for that target. An App may use a
configured user credential for this read, even when the App allows comment writes.
`LoadedPolicy::authorize_read_fallback` authorizes that selection as its own
verification and audit record, inherits the primary's session binding, and never
authorizes a write.

forge-cli applies the fallback when an `api_read` fails with `backend_rate_limited`
under an enforced policy whose principal has a `read_fallback`. It makes exactly one
attempt as the fallback principal, in place of the same-credential retry, and returns
the original error unchanged when the fallback is skipped, fails or is limited too. A
call whose resolved operation is `api_write`, including a GraphQL mutation, never
reaches it. Every decision is one `forge.identity.audit.v1` record with
`outcome = "read_fallback"`, `principal`, `fallback_principal`, `profile_id`,
`fallback_profile_id`, `reason = "backend_rate_limited"` and a `result` of `attempted`,
`skipped_same_credential`, `skipped_unresolved` or `fallback_limited`. The fallback
attempt itself is an ordinary `authorized` record for the fallback principal. A limited
fallback drops its own quota reading, never the primary's.

A write that fails with `backend_rate_limited` never uses the fallback.
A throttled `comment_write` returns that error without a durable job. Its
`execution_failed` record names the App and gives `reason = "backend_rate_limited"`.
It produces no `read_fallback` record.
forge-cli queues eligible `api_write` calls, and each queued job is one `write_queued` record with `principal`,
`job_id`, `reason = "backend_rate_limited"` and `not_before`; it names no arguments or
payload. Replays add `write_replayed` (with `result`) and `write_replay_skipped` records
of the same shape. `identity usage` ignores all of these like `read_fallback`.

## Execution and refusal

Identity preparation applies only to the child process. It does not change
shared gh active account, persistent Git author/signing config, or stored remotes.
The explicit `git-cli transport set` command separately owns repository-local
remote URL selection; see its
[operator procedure](../../../git-cli/docs/runbooks/governed-https-transport.md).

For an HTTPS fetch/push, the guard obtains the credential from the configured
system/global Git credential helper using `git credential fill`, with interaction
and tracing disabled. Local/worktree helper entries (including URL-scoped keys,
empty resets, and values reached through local includes) refuse before helper
execution. Scope-inspection failures also refuse. Lookup runs in an owned empty
temporary directory with repository discovery fenced there; local configuration
cannot add a helper between inspection and lookup. Global/system configuration
selectors and the executable environment remain operator-owned, like the
identity policy's configuration selector. See
[Git configuration scopes](https://git-scm.com/docs/git-config#SCOPES).

On macOS, Apple Git 2.54.0 labels its bundled configuration `unknown`. The guard
accepts that scope only for the active Xcode or Command Line Tools installation.
It matches the file to Git's built-in `--exec-path` and checks the regular file
and its parent directories for symlinks, ownership and write permissions. Only
the root-owned `admin` group directory `/Applications` can be group-writable
(mode `0775`). Other unknown origins and command scope refuse authorization.
Refusals identify the scope and key, with URL and remote subsections redacted.
The inspection requests key names only.

The guard verifies the actor of that exact credential against the selected
profile using the same human/App checks as other protected operations. A missing
helper credential or mismatched actor refuses before transport with a fix hint;
the guard does not substitute the profile's API credential. Profile selection,
session binding, operation admission, and audit remain required.

The verified helper token is passed in the Git child's `FORGE_IDENTITY_TOKEN`
environment variable for the actual HTTPS command, without a URL rewrite or
second configured-helper lookup. SSH-shaped remotes
retain the existing profile-credential selection and child-only pinned HTTPS
routing; the stored SSH URL stays unchanged. In either case the child has an
empty credential-helper list followed by a helper constrained to the selected
HTTPS host/repository, no interactive credential fallback, and redirects disabled.

The command-scope executable overrides are exactly `core.hooksPath=/dev/null`,
`core.fsmonitor=false`, and `core.alternateRefsCommand=`. They prevent repository
hooks, fsmonitor programs, and alternate-refs commands from running with the token.

The closed network-configuration refusal list is `http.proxy`, `http.sslCAInfo`,
and `http.sslCAPath` (including their `http.<url>.*` forms), plus
`remote.<name>.proxy`. Repository/worktree
entries refuse before credential authorization with
`identity_transport_config_untrusted` and a system/global configuration fix hint.
Empty resets and entries reached through local includes also refuse, even when a
URL-specific entry does not match the selected destination. Scope-inspection
failures also refuse. This uses the same scope rules as the helper refusal;
system/global proxy and CA values remain effective. It applies to HTTPS remotes
and SSH-shaped remotes routed through pinned HTTPS.

Other repository-configured commands remain operator-owned and may inherit the
token if Git starts them. The pinned credential helper and HTTPS transport still
inherit the Git environment; their executable environment remains operator-owned.
These overrides do not change stored Git configuration or commit signing and
authoring behavior.

TLS certificate verification is enforced for the selected URL, overriding inherited
`http.sslVerify` settings and removing `GIT_SSL_NO_VERIFY` from the child.
Pre-existing URL rewrites or HTTP credential headers refuse. Credentials are never
put into argv or remote URLs. Native SSH authentication, custom ports, insecure
HTTP, local-file transport, clones, pulls, submodules, stashes, and tag authoring are unsupported
under policy and refuse.

New commits set author and committer from the profile, force OpenPGP signing with
its exact fingerprint, and verify key availability first. Conflicting repository
identity or author/committer environment overrides refuse. Amend/history-producing
operations and caller author/signing overrides refuse rather than silently
rewriting attribution. This includes attached/abbreviated signing-key options and
message-reuse options that retain another commit's author. Local `merge --ff-only` preserves existing commits and
remains available. The existing default-branch/signing/delivery gates remain
independent. An installed policy does not authorize a commit or provider operation.

`semantic-commit rebase` is the dedicated linear replay exception. Its finite
entry point requires a clean, non-default managed linked worktree to start,
cached remote default-branch metadata and a verified original branch.
The shared replay executor rechecks that
branch against attached HEAD or the saved merge-backend branch and original tip,
and uses its remote precedence during detached continuation. It preserves the
original author names, emails, dates and messages.

Start and continuation use the same policy gate as `commit`. An absent policy
leaves the committer and signing configuration to Git. An `asserted-only`
policy without a principal or required session binding does the same, subject
to the non-interactive gate (`warn` prints the usual warning, `allow` is silent
and `deny` refuses). An applicable policy authenticates the committer and pins
the signer on every invocation. Policy read or validation errors, unknown
principals and authorization failures refuse before replay. With policy active,
generic `prepare_git` still refuses raw rebase and other history authoring overrides.

The replay executor accepts only the owner's fixed initial replay arguments or
continuation. Saved continuation must enable keyless signing and contain ordinary
pick commands; explicit saved keys, exec/merge programs, autostash and ref updates
refuse before execution. A conflict or signing failure retains Git's recovery
state. Replay never retries unsigned or aborts automatically. See the
[`semantic-commit` replay interface](../../../semantic-commit/README.md#rebase).

`git-cli open pr` uses one selected collaboration repository when it contacts gh;
a credential refusal does not try another identity or ambient repository.
Raw external `git`/`gh` invocations outside these managed runners are not covered.

Credential, actor, Git metadata, and signer probes share the caller's deadline
with execution where the runner supplies one. Standalone identity preparation
and diagnostics have a finite 30-second probe budget. Each probe bounds captured
stdout and stderr to 8 MiB, kills its process group on refusal, and reaps its leader;
probe errors contain stable codes rather than captured child output.

## Actor verification reuse

A successful actor verification is reused, in memory for the life of the process
and across processes through a short-lived on-disk cache, so repeated and
long-running commands (`pr wait-checks`, the `pr merge` queue poll, background
patrols that start many short processes) probe the actor once instead of before
every managed `gh` call.

- **What is cached:** the verified actor and the time it was verified, keyed by a
  one-way SHA-256 digest of the provider, credential, host, principal, expected login (for
  an App profile also the app slug, app id and the repository whose installation
  coverage was checked) and the audit state root. The credential itself is never
  stored or logged.
- **Where:** `<state>/forge-cli/cache/` (the audit state root), a `0700`
  directory of `0600` files owned by the current user. A directory or file that
  is a symbolic link, has other modes or another owner, is oversized, malformed,
  expired or dated in the future is a miss. Writers hold an advisory lock and
  publish an entry by renaming a complete temporary file. Any failure to read or
  write the cache is a miss, never an error.
- **Only success is cached.** An actor mismatch, missing coverage or any probe
  failure leaves no entry and is verified again on the next call. A verification
  is remembered only after its `authorized` audit record is written, so a cached
  verification was always audited; if that write fails the call is refused and
  the next call probes again.
- **Invalidation:** an in-memory entry expires after 10 minutes and a disk entry
  after 5 minutes; a different credential, host, principal, expected identity or
  state root is a different key and verifies again. A managed `gh` call or a
  protected GitLab project read that receives HTTP 401 or 403 drops the entry
  from both caches so the next call re-verifies.
- **Single flight:** concurrent managed calls with the same key, in one process or
  several, share one probe: a process that misses waits (up to 20 seconds) for the
  lock held by the verifying process and then reads its result. The first byte of
  the key selects one of 256 lock files (`verify-<byte>.lock`), so processes that
  verify different keys, such as an App profile for different repositories, rarely
  wait for each other.
- **Audit:** the `authorized` record carries `actor_verification` with `cached`
  (`true` when a prior verification, by this or another process, was reused) and
  `verified_at`, the time of the verification that was used.

### Rate-limit reading reuse

The GraphQL rate-limit preflight of `forge-cli` shares its reading the same way. A
reading above the gate's minimum is stored for 30 seconds under a digest of the
host, principal and credential (never the credential), in the same directory with
the same checks, and skips `gh api rate_limit` in other processes of that identity.
A reading at or below the minimum is never shared, and a `backend_rate_limited`
response drops the stored reading.

## Diagnostics and audit

```text
forge-cli --repo example/project identity explain --operation api-read
forge-cli --repo example/project identity doctor --operation commit
```

`--operation` values: `api-read`, `api-write`, `git-read`, `git-push`, `commit`.
`explain` is strictly read-only: no credential reads, provider calls, or audit
writes. It reports enforcement, principal, matched rule, profile, and target.
`doctor` makes read-only credential/actor/key probes and records private audit;
it creates no provider object and changes no credentials or identity settings.
Both support JSON envelopes `cli.forge-cli.identity.explain.v1` and
`cli.forge-cli.identity.doctor.v1`. With no policy, they report `enforced: false`.

A `gh api graphql` call is authorized and audited by its document, not by its
command's scope: a query is `api_read`, a mutation is `api_write`. A call whose
document is neither keeps the scope's operation for user credentials.
An App treats such a call as `api_write`.

Private audit is `${XDG_STATE_HOME:-$HOME/.local/state}/forge-cli/identity-audit.jsonl`
(mode 0600). Records use `forge.identity.audit.v1`, with policy version/digest,
principal/session reference, repository, operation, rule/profile, observed actor,
how the actor was verified (`actor_verification`, on `authorized` records),
selected signer, and authorization/refusal/execution outcome. Captured successful
new commits include the commit SHA. Refusals before target resolution have a null
target. No credential values, raw source lines, subprocess arguments, URLs with
credentials, or provider response bodies are retained. Audit inability refuses
before execution; `identity_audit_failed_after_execution` explicitly denotes
partial success if an execution completed before a subsequent append failed.

Every record carries `command`, the parsed forge-cli subcommand path (for example,
`pr review-handoff inspect`), without arguments or option values.

Every record also carries `caller_site`, an optional caller label that names the
background job or site that asked for the provider call, so usage can be grouped
by caller and principal. `forge-cli` takes it from the global `--caller-site
<LABEL>` flag or the `FORGE_CALLER_SITE` environment variable; the flag wins and an
empty environment value counts as unset. A label is 1-64 bytes of `[a-z0-9._:-]`
and must never hold a secret. Any other value is refused with the
`caller_site_invalid` validation error (exit 65) before identity resolution, any
provider call, or any audit write. With no label the field is an explicit `null`,
never a guess. The label is not part of any cache key.

`forge-cli identity usage` reads the active audit file and its rotated copies and
groups records in the window `[since, until)` by `principal`, `caller_site`, and `command`. It
never writes an audit record. Per group, `calls` counts `authorized` records (each is
one allowed provider call) and `refused` counts every other record except the
`execution_succeeded`, `execution_failed` and `read_fallback` records that accompany an
already counted call. `unparsed_records` counts lines that are not a record with a valid `timestamp`. The
`since` and `until` bounds accept an RFC 3339 timestamp or an age (`30m`, `24h`, `7d`,
counted back from now); an invalid bound or `since >= until` is refused with the
`usage_window_invalid` validation error (exit 65). Records written before the label
existed have no `caller_site` key and group as unset. Records without `command`
group as unknown (`null` in JSON and `(unknown)` in text). Because rotation keeps at most
five files, a window older than the oldest retained record is silently incomplete.

The audit file is size-bounded. Before an append would push the active
`identity-audit.jsonl` past 4 MiB, it is renamed to `identity-audit.jsonl.1`, older
copies shift to `.2` through `.4`, and the previous `.4` is deleted; the record being
written always lands whole in the new active file. At most five files exist (the
active file plus four rotated copies, 20 MiB on disk, given records far smaller than
the limit), all mode 0600.

Writers serialise rotation and append on an advisory lock
file `identity-audit.lock` in the same directory, so concurrent writers neither lose
nor interleave records. Lock acquisition waits at most one second. A timeout reports
`identity_audit_lock_timeout`: required audit fails closed, while the optional
unasserted warning audit emits that code and continues. Record format is unchanged.
Rotation adds no provider call and no identity probe. A file larger than the limit left by an earlier version is
rotated whole on its first append and leaves the retained set after four further
rotations; a host may delete it earlier by hand.

Typed refusal codes include `identity_policy_invalid`, `identity_policy_version`,
`identity_principal_missing`, `identity_principal_unknown`,
`identity_repository_unknown`, `identity_org_uncovered`, `identity_unasserted_noninteractive`, `identity_rule_ambiguous`, `identity_path_conflict`,
`identity_operation_denied`, `identity_target_unknown`, `identity_target_ambiguous`,
`identity_gitlab_host_not_configured_add_gitlab_hosts`,
`identity_credential_missing`, `identity_credential_kind_unsupported`, `identity_actor_unavailable`,
`identity_actor_mismatch`, `identity_app_repository_missing`,
`identity_signing_key_missing`, `identity_commit_mismatch`, and transport/override
refusals. `forge-cli` maps policy refusals to DATA (65);
`identity_probe_timeout` and `identity_probe_output_limit` map to UNAVAILABLE (69).
An `identity_actor_unavailable` JSON error retains bounded
`details.retryable`, `details.next_action`, and `details.recovery` fields, plus a
`details.cause` containing the lookup operation, stage, classification, attempt,
and (when available) HTTP status, numeric `Retry-After` of at most 30 seconds,
and a validated GitHub request ID. Tokens, response bodies, stderr and command
arguments are never included. Actor probes retry HTTP 429 and 5xx failures and a
`gh` process failure that returned no HTTP response (`nonzero_exit`), at most
three attempts within the existing shared probe deadline; each reports
`retryable=true`. 401/403, actor mismatch, invalid JSON and a probe that cannot
be started are not retried.
Git runner callers retain their
existing error envelopes/exit mapping and receive stable codes in diagnostics.
TOML source diagnostics and credential-probe output are suppressed. Protected
subprocess stdout/stderr redact the selected credential before callers receive it.

## Validation and rollout

Fixture coverage includes different principals on one repository, precedence,
path conflicts, explicit defaults, operation denial, strict-schema/source canaries,
named credential lookup, missing credentials without fallback, human/App actor and
coverage checks, selected push URLs, linked worktrees, constrained helpers, and
an ephemeral-key signed commit with author/committer/signer read-back.

Phase 2 binds the launch interface to authenticated session lineage and managed
entrypoints. Phase 3 installs private metadata, provisions credentials/signers
through their existing owners, and performs disposable-repository concurrent
identity and rollout/rollback acceptance. No private policy or host installation
is included here. Removing the policy restores the existing managed behavior.

Credential backend references:
[gh named-token lookup](https://cli.github.com/manual/gh_auth_token),
[gh environment precedence](https://cli.github.com/manual/gh_help_environment),
[Git credential helpers](https://git-scm.com/docs/gitcredentials), and
[App installation authentication](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/authenticating-as-a-github-app-installation).
