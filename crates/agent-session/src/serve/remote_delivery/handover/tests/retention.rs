use super::{relay::internal, *};
use crate::coordination::handover::participant::{
    admission_space, available_for_test, interrupt_publication, seed_aborts,
};
use crate::resume_session::evidence_tests::loopback_endpoint;
use pretty_assertions::assert_eq;

fn path(http: &Http, request: &Value) -> PathBuf {
    http.receiver
        .context
        .state_dir
        .join("handover-audits")
        .join(request["handover_id"].as_str().unwrap())
}

pub(super) fn entries(http: &Http, request: &Value) -> Vec<Value> {
    serde_json::from_slice(&fs::read(path(http, request)).unwrap()).unwrap()
}

// Dispatch on this thread so the participant's deterministic publication
// and available-space controls cover exactly this request.
fn dispatch(http: &Http, caller: &Identity, body: &Value) -> Result<Value, Failure> {
    let bytes = body.to_string().into_bytes();
    let b = Binding::decode(
        &encoded(&http.binding(caller, &bytes)),
        &http.receiver,
        "transfer",
        &bytes,
    )
    .unwrap();
    http.receiver
        .dispatch(b, &bytes, Instant::now())
        .map(|data| serde_json::from_slice(&data).unwrap())
}

#[tokio::test]
async fn handover_full_direction_still_settles_after_refused_abort() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux, "p").await;
    let caller = identity("c", "caller");
    let req = client_request(&p, &identity("s", "successor"));
    let effect = id();
    for step in ["observe", "prepare"] {
        assert_eq!(
            http.call(&caller, &internal(&req, &effect, step, "p"))
                .await
                .0,
            200
        );
    }
    let abort = |key: &str| internal(&req, key, "abort", "p");
    assert_eq!(
        http.call(&caller, &abort(&id())).await.1["data"]["state"],
        "aborted"
    );
    let mut log = entries(&http, &req);
    let template = log.last().unwrap().clone();
    let ids: Vec<_> = (0..1278).map(|_| id()).collect();
    seed_aborts(&ctx.state_dir, req["handover_id"].as_str().unwrap(), &ids);
    for key in ids {
        let mut entry = template.clone();
        entry["operation"]["effect_id"] = json!(key);
        entry["nonce"] = json!(id());
        log.push(entry);
    }
    fs::write(path(&http, &req), serde_json::to_vec(&log).unwrap()).unwrap();
    assert_eq!(
        http.call(&caller, &abort(&id())).await.1["data"]["state"],
        "aborted"
    );
    let (status, refused) = http.call(&caller, &abort(&id())).await;
    assert_eq!(status, 503);
    assert_eq!(refused["error"]["details"]["cause"], "limit-exceeded");
    for _ in 0..2 {
        assert_eq!(
            http.call(&caller, &abort(&effect)).await.1["data"]["state"],
            "aborted"
        );
    }
    assert_eq!(
        http.call(&caller, &internal(&req, &effect, "inspect", "p"))
            .await
            .1["data"]["state"],
        "aborted"
    );
    assert_eq!(
        entries(&http, &req)
            .iter()
            .filter(|e| e["step"] == "abort")
            .count(),
        1281
    );
}

#[tokio::test]
async fn handover_refused_row_commit_then_abort_uses_one_decision() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx, tmux, "p").await;
    let caller = identity("c", "caller");
    let req = client_request(&p, &identity("s", "successor"));
    let effect = id();
    let call = |step| internal(&req, &effect, step, "p");
    let observed = http.call(&caller, &call("observe")).await.1;
    let row = &observed["data"]["messages"][0];
    let mut prepare = call("prepare");
    for key in ["source_message_id", "source_revision"] {
        prepare[key] = row[key].clone();
    }
    assert_eq!(
        http.call(&caller, &prepare).await.1["data"]["state"],
        "prepared"
    );
    assert_eq!(
        http.call(&caller, &call("commit")).await.1["error"]["code"],
        "handover-reconcile-required"
    );
    assert_eq!(
        http.call(&caller, &call("abort")).await.1["data"]["state"],
        "aborted"
    );
    let log = entries(&http, &req);
    assert_eq!(log.len(), 2);
    assert_eq!(log[1]["step"], "abort");
    assert_eq!(log[1]["result"], "aborted");
}

#[tokio::test]
async fn handover_previews_leave_all_documents_available() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux, "p").await;
    let caller = identity("c", "caller");
    let request = || client_request(&p, &identity("s", "successor"));
    for _ in 0..256 {
        let mut req = request();
        req["apply"] = json!(false);
        req["final"] = json!(true);
        let mut scan = internal(&req, &id(), "observe", "p");
        scan["scan"] = json!(true);
        assert_eq!(
            http.call(&caller, &scan).await.1["data"]["scan_complete"],
            true
        );
    }
    assert!(!ctx.state_dir.join("handover-index.json").exists());
    let req = request();
    let effect = id();
    for step in ["observe", "prepare"] {
        let (status, _) = http
            .call(&caller, &internal(&req, &effect, step, "p"))
            .await;
        assert_eq!(status, 200);
    }
    assert_eq!(
        fs::read_dir(ctx.state_dir.join("handover-audits"))
            .unwrap()
            .count(),
        1
    );
}

#[tokio::test]
async fn handover_document_bound_preserves_existing_decisions() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    let caller = identity("c", "caller");
    let request = || client_request(&identity("p", "source"), &identity("s", "target"));
    let first = internal(&request(), &id(), "abort", "p");
    for _ in 0..255 {
        let body = internal(&request(), &id(), "abort", "p");
        assert_eq!(
            dispatch(&http, &caller, &body).unwrap()["data"]["state"],
            "aborted"
        );
    }
    assert_eq!(
        dispatch(&http, &caller, &first).unwrap()["data"]["state"],
        "aborted"
    );
    let extra = internal(&request(), &id(), "abort", "p");
    assert_eq!(
        dispatch(&http, &caller, &extra).unwrap_err().cause,
        Some("limit-exceeded")
    );
    assert!(!path(&http, &extra["request"]).exists());
    assert_eq!(
        fs::read_dir(dir.path().join("handover-audits"))
            .unwrap()
            .count(),
        256
    );
    assert_eq!(
        dispatch(&http, &caller, &first).unwrap()["data"]["state"],
        "aborted"
    );
}

#[tokio::test]
async fn handover_space_refusal_leaves_no_pair_audit() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux, "p").await;
    let caller = identity("c", "caller");
    let req = client_request(&p, &identity("s", "successor"));
    let effect = id();
    let call = |step| internal(&req, &effect, step, "p");
    dispatch(&http, &caller, &call("observe")).unwrap();
    available_for_test(Some(admission_space() - 1));
    let error = dispatch(&http, &caller, &call("prepare")).unwrap_err();
    available_for_test(None);
    assert_eq!(error.cause, Some("limit-exceeded"));
    assert!(!ctx.state_dir.join("handover-index.json").exists());
    assert!(!path(&http, &req).exists());
}

#[tokio::test]
async fn handover_binding_conflict_leaves_no_empty_document() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    let caller = identity("c", "caller");
    let mut req = client_request(&identity("p", "source"), &identity("s", "target"));
    let effect = id();
    let abort = internal(&req, &effect, "abort", "p");
    assert_eq!(http.call(&caller, &abort).await.0, 200);
    req["handover_id"] = json!(id());
    let conflict = internal(&req, &effect, "abort", "p");
    assert_eq!(
        http.call(&caller, &conflict).await.1["error"]["code"],
        "handover-binding-conflict"
    );
    assert!(!path(&http, &req).exists());
    assert_eq!(http.call(&caller, &abort).await.0, 200);
}

#[tokio::test]
async fn handover_uncertain_publication_keeps_intent_until_inspect() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    let caller = identity("c", "caller");
    let req = client_request(&identity("p", "source"), &identity("s", "target"));
    let effect = id();
    let call = |step| internal(&req, &effect, step, "p");
    interrupt_publication(true);
    assert_eq!(
        dispatch(&http, &caller, &call("abort")).unwrap_err().code,
        "handover-reconcile-required"
    );
    assert!(entries(&http, &req)[0]["result"].is_null());
    assert_eq!(
        http.call(&caller, &call("inspect")).await.1["data"]["state"],
        "aborted"
    );
    assert_eq!(entries(&http, &req)[0]["result"], "aborted");
}

#[tokio::test]
async fn handover_scan_repeat_limit_is_local_to_the_effect_across_restart() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux.clone(), "p").await;
    let caller = identity("c", "caller");
    let mut req = client_request(&p, &identity("s", "target"));
    req["final"] = json!(true);
    let mut scan = internal(&req, &id(), "observe", "p");
    scan["scan"] = json!(true);
    let mut nonces = Vec::new();
    for _ in 0..=16 {
        let (status, reply) = http.call(&caller, &scan).await;
        assert_eq!(status, 200, "{reply}");
        nonces.push(reply["data"]["nonce"].clone());
    }
    let before = fs::read(path(&http, &req)).unwrap();
    drop(http);
    let http = Http::open(ctx.clone(), tmux, "p").await;
    // If admission runs too late the unreadable inventory masks the bound.
    let bad = ctx.state_dir.join("sessions/unreadable");
    fs::create_dir(&bad).unwrap();
    let bytes = scan.to_string().into_bytes();
    let binding = encoded(&http.binding(&caller, &bytes));
    let (status, reply) = send(http.post("transfer", &binding, bytes.clone())).await;
    assert_eq!(status, 503);
    assert_eq!(reply["error"]["details"]["cause"], "limit-exceeded");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("new effect ID")
    );
    assert_eq!(send(http.post("transfer", &binding, bytes)).await.0, 403);
    assert_eq!(fs::read(path(&http, &req)).unwrap(), before);
    fs::remove_dir(bad).unwrap();
    scan["effect_id"] = json!(id());
    assert_eq!(
        http.call(&caller, &scan).await.1["data"]["scan_complete"],
        true
    );
    let effect = id();
    for (step, state) in [
        ("observe", "observed"),
        ("prepare", "prepared"),
        ("abort", "aborted"),
        ("inspect", "aborted"),
    ] {
        assert_eq!(
            http.call(&caller, &internal(&req, &effect, step, "p"))
                .await
                .1["data"]["state"],
            state
        );
    }
    let log = entries(&http, &req);
    assert_eq!(log[0]["nonce"], nonces[0]);
    let repeats = log[0]["repeats"].as_array().unwrap();
    assert_eq!(repeats.len(), 16);
    for (repeat, nonce) in repeats.iter().zip(&nonces[1..]) {
        assert_eq!(repeat["nonce"], *nonce);
        assert_eq!(repeat.as_object().unwrap().len(), 4);
        assert!(repeat["at"].is_i64());
        assert_eq!(repeat["evidence"].as_str().unwrap().len(), 64);
        assert_eq!(repeat["children"], 0);
    }
}

#[tokio::test]
async fn handover_maximum_scan_and_all_repeats_fit_one_entry() {
    use crate::coordination::handover::participant::{AUDIT_BYTES, AUDIT_ENTRY, AUDIT_SLOTS};
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sessions")).unwrap();
    let http = Http::open(context(&dir, "scan"), "unused".into(), "scan").await;
    let mut caller = identity("c", "caller");
    let mut req = client_request(&identity("p", "source"), &identity("s", "target"));
    let pad = wire::CLIENT - req.to_string().len();
    req["source"]["session_incarnation"] = json!(format!("launch-source{}", "x".repeat(pad)));
    assert_eq!(req.to_string().len(), 65536);
    let scan = json!({"request":req,"effect_id":id(),"step":"observe","scan":true});
    let bytes = scan.to_string().into_bytes();
    let pad = 6144 - http.binding(&caller, &bytes).to_string().len();
    caller.session_incarnation.push_str(&"y".repeat(pad));
    assert_eq!(encoded(&http.binding(&caller, &bytes)).len(), wire::BINDING);
    for _ in 0..=16 {
        assert_eq!(
            dispatch(&http, &caller, &scan).unwrap()["data"]["scan_complete"],
            true
        );
    }
    let mut log = entries(&http, &req);
    assert_eq!(log.len(), 1);
    let entry = &mut log[0];
    assert_eq!(entry["repeats"].as_array().map(Vec::len), Some(16));
    entry["at"] = json!(i64::MIN);
    entry["complete_scan_children"] = json!(1024);
    for item in entry["repeats"].as_array_mut().unwrap() {
        item["at"] = json!(i64::MIN);
        item["children"] = json!(1024);
    }
    let bytes = serde_json::to_vec(entry).unwrap().len() as u64 + 1;
    assert!(bytes <= AUDIT_ENTRY);
    assert!(2 * 3 * AUDIT_SLOTS as u64 * bytes + 2 <= AUDIT_BYTES);
}

#[tokio::test]
async fn handover_inspect_releases_unpublished_decision_after_interruption() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux.clone(), "p").await;
    let caller = identity("c", "caller");
    let req = client_request(&p, &identity("s", "target"));
    let effect = id();
    let call = |step| internal(&req, &effect, step, "p");
    for step in ["observe", "prepare"] {
        assert_eq!(http.call(&caller, &call(step)).await.0, 200);
    }
    // Stop after staging but before replacing the index or finishing the audit.
    let bytes = call("commit").to_string().into_bytes();
    let b = Binding::decode(
        &encoded(&http.binding(&caller, &bytes)),
        &http.receiver,
        "transfer",
        &bytes,
    )
    .unwrap();
    let r = wire::internal(&bytes, &b).unwrap();
    audit::consume(&ctx, &b).unwrap();
    interrupt_publication(false);
    let refusal = http
        .receiver
        .handle_bound(&b, &r, Instant::now())
        .unwrap_err();
    assert_eq!(refusal.code, "handover-evidence-unavailable");
    assert!(entries(&http, &req)[1]["result"].is_null());
    drop(http);
    let restarted = Http::open(ctx, tmux, "p").await;
    assert_eq!(
        restarted.call(&caller, &call("inspect")).await.1["data"]["state"],
        "prepared"
    );
    assert_eq!(
        restarted.call(&caller, &call("abort")).await.1["data"]["state"],
        "aborted"
    );
    assert_eq!(entries(&restarted, &req).len(), 2);
}
