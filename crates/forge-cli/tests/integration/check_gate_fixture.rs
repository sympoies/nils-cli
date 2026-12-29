//! Translate the existing rollup scenarios into explicit head/configuration
//! fixtures for gate tests. New registration tests use native REST fixtures.
/// Shell that answers the single-query poll read (`ForgeCheckPoll`) from the
/// stub's own REST check-runs reply. Expects `fixture_repo` (`owner/name`) and
/// `fixture_head` to be set.
pub const POLL_REPLY: &str = r#"rest_runs=$("$0" api "repos/$fixture_repo/commits/$fixture_head/check-runs?per_page=100")
python3 -c 'import json,sys; repo,head=sys.argv[1:3]; runs=json.loads(sys.argv[3])["check_runs"]; nodes=[{"databaseId":i,"app":None,"workflowRun":({"workflow":{"name":r["workflow"]}} if r.get("workflow") else None),"checkRuns":{"totalCount":1,"nodes":[{"name":r["name"],"status":r["status"],"conclusion":r["conclusion"],"detailsUrl":r.get("details_url")}]}} for i,r in enumerate(runs)]; print(json.dumps({"data":{"repository":{"pullRequest":{"headRefOid":head,"baseRefName":"main","url":"https://github.com/%s/pull/42"%repo,"commits":{"nodes":[{"commit":{"oid":head,"checkSuites":{"totalCount":len(nodes),"nodes":nodes},"status":{"contexts":[]}}}]}}}}}))' "$fixture_repo" "$fixture_head" "$rest_runs""#;

pub fn adapt(body: &str) -> String {
    let shim = r#"
if [ "$1" = "--rollup-gate-fixture" ]; then
  shift
else
  case "$1 $2" in
    "pr view")
      case " $* " in
        *" headRefOid,baseRefName,url "*)
          fixture_repo=example/project
          previous=
          for arg in "$@"; do
            if [ "$previous" = "--repo" ] || [ "$previous" = "-R" ]; then fixture_repo="$arg"; fi
            previous="$arg"
          done
          printf '{"headRefOid":"fixture-head","baseRefName":"main","url":"https://github.com/%s/pull/42"}\n' "$fixture_repo"
          exit 0;;
      esac;;
    "api graphql")
      case " $* " in
        *"ForgeCheckPoll"*)
          fixture_owner=
          fixture_name=
          for arg in "$@"; do
            case "$arg" in owner=*) fixture_owner="${arg#owner=}";; name=*) fixture_name="${arg#name=}";; esac
          done
          fixture_repo="$fixture_owner/$fixture_name"
          fixture_head=fixture-head
          @POLL_REPLY@
          exit 0;;
        *"ForgeCheckRequirements"*)
          python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); print(json.dumps({"data":{"repository":{"ref":{"branchProtectionRule":{"requiredStatusChecks":[{"context":r["name"],"app":None} for r in rows]}}}}}))' "$0.required"
          exit 0;;
      esac;;
    "api repos/"*)
      case "$2" in
        */rules/branches/*) echo '[]'; exit 0;;
        */commits/*/check-runs\?*)
          "$0" --rollup-gate-fixture pr checks 1 --json name,state,bucket,workflow,link,startedAt,completedAt,description > "$0.all" || test -s "$0.all" || printf '[]' > "$0.all"
          "$0" --rollup-gate-fixture pr checks 1 --required --json name,state,bucket,workflow,link,startedAt,completedAt,description > "$0.required" || test -s "$0.required" || printf '[]' > "$0.required"
          python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); req=json.load(open(sys.argv[2])); names={r["name"] for r in rows}; rows += [r for r in req if r["name"] not in names]; conv={"pass":"success","fail":"failure","cancel":"cancelled","skipping":"skipped"}; runs=[{"name":r["name"],"status":"in_progress" if r.get("bucket")=="pending" else "completed","conclusion":None if r.get("bucket")=="pending" else conv.get(r.get("bucket"), r.get("conclusion", "success")),"details_url":r.get("link"),"workflow":r.get("workflow")} for r in rows]; print(json.dumps({"total_count":len(runs),"check_runs":runs}))' "$0.all" "$0.required"
          exit 0;;
        */commits/*/status\?*) echo '{"total_count":0,"statuses":[]}'; exit 0;;
      esac;;
  esac
fi
"#;
    let shim = shim.replace("@POLL_REPLY@", POLL_REPLY);
    let (first, rest) = body.split_once('\n').expect("shell fixture shebang");
    without_review_policy(&format!("{first}\n{shim}\n{rest}"))
}

pub fn without_review_policy(body: &str) -> String {
    let (first, rest) = body.split_once('\n').expect("shell fixture shebang");
    // Ordinary gate fixtures model a verified, policy-free default tree.
    // Explicit policy fixtures provide the entire read sequence themselves.
    let trusted_tree = if body.contains("/git/ref/heads/") {
        ""
    } else {
        r#"
if [ "$1" = api ]; then
  tip=1111111111111111111111111111111111111111
  case "$2" in
    repos/*/*/git/ref/heads/main) echo '{"ref":"refs/heads/main","object":{"sha":"'"$tip"'"}}'; exit 0 ;;
    repos/*/*/git/commits/$tip) echo '{"sha":"'"$tip"'","tree":{"sha":"'"$tip"'"}}'; exit 0 ;;
    repos/*/*/git/trees/$tip\?recursive=1) echo '{"sha":"'"$tip"'","truncated":false,"tree":[]}'; exit 0 ;;
    repos/*/*/*) ;;
    repos/*/*) printf '{"full_name":"%s","default_branch":"main"}\n' "${2#repos/}"; exit 0 ;;
  esac
fi
"#
    };
    format!("{first}\n{trusted_tree}\n{rest}")
}

pub fn assert_no_all_check_call_after_required(calls: &str) {
    let required_index = calls
        .lines()
        .position(|line| line.contains("--required"))
        .expect("required-only classification call");
    assert!(
        calls
            .lines()
            .skip(required_index + 1)
            .all(|line| line.contains("--required")),
        "terminal retained snapshots must not trigger a later all-check request"
    );
}
