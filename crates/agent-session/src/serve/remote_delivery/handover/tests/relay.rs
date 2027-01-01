//! A relay stub withholds decisions if it cannot prove continuity.
use super::*;
use crate::coordination::broker::test_support;
use crate::resume_session::evidence_tests::loopback_endpoint;
use pretty_assertions::assert_eq;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

struct Caller(Child);
impl Drop for Caller {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        self.0.wait().unwrap();
    }
}

fn seed(ctx: &CliContext, machine: &str, secret: &str) -> (Caller, Identity) {
    let caller = Caller(
        Command::new("cat")
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let id = identity(machine, "caller");
    let mut proof = test_support::process_group_identity(caller.0.id() as _);
    proof["launch_id"] = json!(id.session_incarnation);
    let record:crate::SessionRecord=serde_json::from_value(json!({
        "schema_version":crate::SESSION_DOCUMENT_VERSION,"id":id.session_id,
        "agent":"codex","mode":"interactive","cwd":ctx.state_dir,
        "tmux_session":"fixture","created_at":CREATED,"updated_at":CREATED,
        "runtime":{"kind":"tmux","tmux_session":"fixture","generation":1,"started_at":CREATED,"launch_id":id.session_incarnation},
        "delete_tmux_identity":proof,
    })).unwrap();
    crate::write_session_record(ctx, &record).unwrap();
    let live = crate::coordination_runtime_evidence(ctx, &record).unwrap();
    test_support::seed_live_broker(ctx, &id.session_id, &id.session_incarnation, live.identity);
    let path = coordination::capability_path(ctx, &id.session_id, &id.session_incarnation);
    nils_common::fs::write_atomic(&path, secret.as_bytes(), 0o600).unwrap();
    coordination::handover::seed_origin(ctx, &id, live.identity_digest, secret);
    (caller, id)
}

struct Relay {
    origin: Arc<Http>,
    peers: Vec<Arc<Http>>,
    designation: Identity,
    effect: String,
}

pub(super) fn internal(request: &Value, effect: &str, step: &str, machine: &str) -> Value {
    let mut body = json!({"request":request,"step":step,"effect_id":effect});
    if matches!(step, "observe" | "prepare") {
        if request["source"]["machine"] == machine {
            body["predecessor_base"] = request["source"].clone();
        }
        if request["destination"]["machine"] == machine {
            body["successor_base"] = request["destination"].clone();
        }
    }
    body
}

async fn relay(
    State(r): State<Arc<Relay>>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> StatusCode {
    let cfg = r.origin.receiver.relay.as_ref().unwrap();
    if header(&headers, "authorization") != Some(format!("Bearer {}", cfg.token).as_str())
        || header(&headers, wire::CALLER_HEADER)
            != Some(origin::encode(&r.designation).unwrap().as_str())
        || headers.contains_key(wire::RELAY)
        || headers.contains_key(wire::HEADER)
    {
        return StatusCode::FORBIDDEN;
    }
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    let mut row = None;
    for step in ["observe", "prepare"] {
        for peer in &r.peers {
            let machine = &peer.receiver.machine;
            let mut body = internal(&request, &r.effect, step, machine);
            if machine == "p" && step == "prepare" {
                let selected: &Value = row.as_ref().unwrap();
                body["source_message_id"] = selected["source_message_id"].clone();
                body["source_revision"] = selected["source_revision"].clone();
            }
            let (status, reply) = peer.call(&r.designation, &body).await;
            assert_eq!(status, 200, "{reply}");
            let data = &reply["data"];
            assert_eq!(data["handover_stage"], "forward");
            assert_eq!(data["children"], json!([]));
            assert_eq!(
                data["state"],
                if step == "observe" {
                    "observed"
                } else {
                    "prepared"
                }
            );
            assert!(
                data["runtimes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|v| v["identity"]["machine"] == *machine
                        && v.get("carry_sequence").is_none())
            );
            if machine == &r.designation.machine {
                assert!(
                    data["runtimes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|v| v["identity"] == json!(r.designation)
                            && v["ready"] == true
                            && v["stopped"] == false)
                );
            }
            assert_eq!(
                data.get("predecessor_resumes"),
                (machine == "p").then_some(&json!([]))
            );
            assert_eq!(
                data.get("successor_resumes"),
                (machine == "s").then_some(&json!([]))
            );
            if machine == "p" && step == "observe" {
                assert_eq!(data["remaining_unread"], 1);
                assert_eq!(data["other_incarnation_unread"], 0);
                assert_eq!(data["messages"][0]["state"], "eligible");
                row = Some(data["messages"][0].clone());
                assert!(!data.to_string().contains("private body"));
            }
        }
    }
    StatusCode::ACCEPTED
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handover_real_http_origin_at_each_owner_or_on_a_third_host() {
    for location in ["p", "s", "c"] {
        let (_source, pc, pt, p) = loopback_endpoint("p", true);
        let (_dest, sc, st, s) = loopback_endpoint("s", false);
        let third = tempfile::tempdir().unwrap();
        let mut peers = vec![
            Arc::new(Http::open(pc, pt, "p").await),
            Arc::new(Http::open(sc, st, "s").await),
        ];
        if location == "c" {
            peers.push(Arc::new(
                Http::open(context(&third, "c"), "unused".into(), "c").await,
            ));
        }
        let origin = peers
            .iter()
            .find(|h| h.receiver.machine == location)
            .unwrap()
            .clone();
        let secret = id();
        let (_child, caller) = seed(&origin.receiver.context, location, &secret);
        let req = client_request(&p, &s);
        let bytes = req.to_string().into_bytes();
        let effect = id();
        let stub = Arc::new(Relay {
            origin: origin.clone(),
            peers: peers.clone(),
            designation: caller.clone(),
            effect: effect.clone(),
        });
        let (base, server) = listen(
            Router::new()
                .route("/api/coordination/handover/transfer/v1", post(relay))
                .with_state(stub),
        )
        .await;
        let request = origin
            .receiver
            .authorize(&caller.session_id, &secret, "transfer", &bytes)
            .unwrap();
        // A retry holds a separate live request. Dropping it must not
        // invalidate the first request's proof.
        let retry = origin
            .receiver
            .authorize(&caller.session_id, &secret, "transfer", &bytes)
            .unwrap();
        drop(retry);
        let result = origin
            .client
            .post(format!("{base}/api/coordination/handover/transfer/v1"))
            .bearer_auth(&origin.receiver.relay.as_ref().unwrap().token)
            .header(wire::CALLER_HEADER, request.encoded.clone())
            .header("content-type", "application/json")
            .body(bytes.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::ACCEPTED);
        server.abort();
        drop(request);
        // Restore without journal continuity. Only inspect is possible.
        for peer in &peers {
            let body = internal(&req, &effect, "inspect", &peer.receiver.machine);
            assert_eq!(
                peer.call(&caller, &body).await.1["data"]["state"],
                "prepared"
            );
        }
        let fresh = internal(&req, &id(), "observe", location);
        assert_eq!(origin.call(&caller, &fresh).await.0, 401);
        // Neither a bare commit nor a stale journal is delivery proof.
        let unsupported = internal(&req, &effect, "commit", "p");
        assert_eq!(
            peers[0].call(&caller, &unsupported).await.1["error"]["code"],
            "handover-reconcile-required"
        );
        let readback = internal(&req, &effect, "inspect", "p");
        assert_eq!(
            peers[0].call(&caller, &readback).await.1["data"]["state"],
            "prepared"
        );
        // Only the authenticated relay finishes the original effect.
        for peer in &peers {
            let body = internal(&req, &effect, "abort", &peer.receiver.machine);
            for _ in 0..2 {
                assert_eq!(
                    peer.call(&caller, &body).await.1["data"]["state"],
                    "aborted"
                );
            }
            let path = &peer.receiver.context.state_dir;
            let audit = format!("handover-audits/{}", req["handover_id"].as_str().unwrap());
            let pair = format!("handover-pairs/{}", req["handover_id"].as_str().unwrap());
            for file in [
                "handover-index.json",
                "handover-routine.json",
                &audit,
                &pair,
                "handover-nonces.json",
            ] {
                let data = fs::read_to_string(path.join(file)).unwrap();
                for private in [
                    &secret,
                    &peer.receiver.bearer,
                    &peer.receiver.relay.as_ref().unwrap().ingress_token,
                    "private body",
                    "private title",
                ] {
                    assert!(!data.contains(private));
                }
            }
        }
        let _request = origin
            .receiver
            .authorize(&caller.session_id, &secret, "transfer", &bytes)
            .unwrap();
        assert_eq!(origin.call(&caller, &fresh).await.0, 200);
        let path = coordination::capability_path(
            &origin.receiver.context,
            &caller.session_id,
            &caller.session_incarnation,
        );
        fs::rename(path, origin.receiver.context.state_dir.join("revoked")).unwrap();
        let mut prepare = fresh;
        prepare["step"] = json!("prepare");
        assert_eq!(origin.call(&caller, &prepare).await.0, 401);
        prepare["step"] = json!("inspect");
        prepare.as_object_mut().unwrap().remove("predecessor_base");
        prepare.as_object_mut().unwrap().remove("successor_base");
        assert_eq!(
            origin.call(&caller, &prepare).await.1["data"]["state"],
            "absent"
        );
    }
}

#[tokio::test]
async fn handover_registry_timeout_is_not_a_failed_credential() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp, "c");
    let http = Http::open(ctx.clone(), "unused".into(), "c").await;
    let secret = id();
    let (_child, caller) = seed(&ctx, "c", &secret);
    let req = client_request(&identity("p", "source"), &identity("s", "successor"));
    let bytes = req.to_string().into_bytes();
    let _active = http
        .receiver
        .authorize(&caller.session_id, &secret, "transfer", &bytes)
        .unwrap();
    let _registry = coordination::lock_registry(&ctx).unwrap();
    let body = internal(&req, &id(), "observe", "c");
    let (status, reply) = http.call(&caller, &body).await;
    assert_eq!(status, 503);
    assert_eq!(reply["error"]["code"], "coordination-lock-timeout");
    assert_eq!(reply["error"]["details"], json!({}));
    assert!(!ctx.state_dir.join("handover-index.json").exists());
}

#[tokio::test]
async fn handover_source_rejects_an_oversized_batch_without_truncating() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux, "p").await;
    let req = client_request(&p, &identity("s", "successor"));
    let caller = identity("c", "caller");
    for count in [256, 257] {
        {
            let mut locked = coordination::lock_registry(&ctx).unwrap();
            let mut journal = serde_json::to_value(&locked.registry).unwrap();
            let rows = journal["messages"].as_array_mut().unwrap();
            while rows.len() < count {
                let mut row = rows[0].clone();
                row["message_id"] = json!(id());
                rows.push(row);
            }
            locked.registry = serde_json::from_value(journal).unwrap();
            locked.save().unwrap();
        }
        let mut body = internal(&req, &id(), "observe", "p");
        if count == 256 {
            assert_eq!(http.call(&caller, &body).await.0, 200);
            let mut forged = body.clone();
            forged["step"] = json!("prepare");
            forged["source_message_id"] = json!(id());
            forged["source_revision"] = json!(1);
            assert_eq!(http.call(&caller, &forged).await.0, 409);
            body["effect_id"] = json!(id());
        }
        let (status, response) = http.call(&caller, &body).await;
        if count == 256 {
            assert_eq!(status, 200, "{response}");
            assert_eq!(
                response["data"]["messages"].as_array().unwrap().len(),
                count
            );
        } else {
            assert_eq!(status, 503);
            assert_eq!(response["error"]["details"]["cause"], "limit-exceeded");
            assert!(response.get("data").is_none());
        }
        assert!(!ctx.state_dir.join("handover-index.json").exists());
    }
}

#[tokio::test]
async fn handover_inspect_recovers_a_decision_before_audit_completion() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux.clone(), "p").await;
    let caller = identity("c", "caller");
    let request = client_request(&p, &identity("s", "successor"));
    let effect = id();
    for step in ["observe", "prepare"] {
        let body = internal(&request, &effect, step, "p");
        assert_eq!(http.call(&caller, &body).await.0, 200);
    }
    let commit = internal(&request, &effect, "commit", "p");
    let bytes = commit.to_string().into_bytes();
    let b = Binding::decode(
        &encoded(&http.binding(&caller, &bytes)),
        &http.receiver,
        "transfer",
        &bytes,
    )
    .unwrap();
    let r = wire::internal(&bytes, &b).unwrap();
    audit::consume(&http.receiver.context, &b).unwrap();
    http.receiver.handle_bound(&b, &r, Instant::now()).unwrap();
    // Lose the reply and the process before audit::finish.
    drop(http);
    let log = || {
        serde_json::from_slice::<Value>(
            &fs::read(
                ctx.state_dir
                    .join("handover-audits")
                    .join(request["handover_id"].as_str().unwrap()),
            )
            .unwrap(),
        )
        .unwrap()
    };
    assert!(log()[1]["result"].is_null());
    let restarted = Http::open(ctx.clone(), tmux, "p").await;
    let inspect = internal(&request, &effect, "inspect", "p");
    assert_eq!(
        restarted.call(&caller, &inspect).await.1["data"]["state"],
        "committed"
    );
    assert_eq!(log()[1]["result"], "committed");
    assert_eq!(
        restarted.call(&caller, &commit).await.1["data"]["state"],
        "committed"
    );
    let abort = internal(&request, &effect, "abort", "p");
    assert_eq!(restarted.call(&caller, &abort).await.0, 409);
    assert_eq!(
        restarted.call(&caller, &inspect).await.1["data"]["state"],
        "committed"
    );
}

#[tokio::test]
async fn handover_unverified_ingress_cannot_consume_settlement_space() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux, "p").await;
    let caller = identity("origin", "caller");
    let request = client_request(&p, &identity("s", "successor"));
    let effect = id();
    for step in ["observe", "prepare"] {
        let body = internal(&request, &effect, step, "p");
        assert_eq!(http.call(&caller, &body).await.0, 200);
    }
    for _ in 0..70 {
        let (status, reply) = send(http.post("transfer", "invalid", vec![])).await;
        assert_eq!(status, 403);
        assert_eq!(reply["error"]["details"], json!({}));
    }
    let abort = internal(&request, &effect, "abort", "p");
    assert_eq!(
        http.call(&caller, &abort).await.1["data"]["state"],
        "aborted"
    );
    let root = &ctx.state_dir;
    let refusals = root.join("handover-denials.json");
    assert!(refusals.is_file());
    let log: Value = serde_json::from_slice(&fs::read(refusals).unwrap()).unwrap();
    assert!(
        log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["operation"].is_null())
    );
    assert!(
        log["dropped"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v["count"].as_u64().unwrap() > 0)
    );
    assert!(
        root.join("handover-audits")
            .join(request["handover_id"].as_str().unwrap())
            .is_file()
    );
}

#[tokio::test]
async fn handover_nonce_survives_routine_rotation_and_recovery() {
    let (_source, ctx, tmux, p) = loopback_endpoint("p", true);
    let http = Http::open(ctx.clone(), tmux.clone(), "p").await;
    let caller = identity("origin", "caller");
    let request = client_request(&p, &identity("s", "successor"));
    let effect = id();
    for step in ["observe", "prepare"] {
        let body = internal(&request, &effect, step, "p");
        assert_eq!(http.call(&caller, &body).await.0, 200);
    }
    let inspect = internal(&request, &effect, "inspect", "p");
    let bytes = inspect.to_string().into_bytes();
    let b = http.binding(&caller, &bytes);
    assert_eq!(
        send(http.post("transfer", &encoded(&b), bytes.clone()))
            .await
            .0,
        200
    );
    for _ in 0..65 {
        assert_eq!(
            http.call(&caller, &inspect).await.1["data"]["state"],
            "prepared"
        );
    }
    let log: Value =
        serde_json::from_slice(&fs::read(ctx.state_dir.join("handover-routine.json")).unwrap())
            .unwrap();
    assert_eq!(log["entries"].as_array().unwrap().len(), 64);
    assert!(
        log["dropped"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v["count"].as_u64().unwrap() > 0
                && v["first"].as_i64().unwrap() <= v["last"].as_i64().unwrap())
    );
    drop(http);
    let restart = Http::open(ctx, tmux, "p").await;
    assert!(coordination::now_epoch() < b["expires_at"].as_i64().unwrap());
    assert_eq!(
        send(restart.post("transfer", &encoded(&b), bytes)).await.0,
        403
    );
    let abort = internal(&request, &effect, "abort", "p");
    assert_eq!(
        restart.call(&caller, &abort).await.1["data"]["state"],
        "aborted"
    );
    assert_eq!(
        restart.call(&caller, &inspect).await.1["data"]["state"],
        "aborted"
    );
}
