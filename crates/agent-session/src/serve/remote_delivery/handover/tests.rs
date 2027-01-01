//! Real loopback attempts exercise request boundaries before any write.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use pretty_assertions::assert_eq;
use std::fs;

const PRINCIPAL: &str = "principal";
const CREATED: &str = "2030-01-01T00:00:00.123456789Z";

fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn identity(machine: &str, session: &str) -> Identity {
    Identity {
        machine: machine.into(),
        session_id: session.into(),
        session_created_at: CREATED.into(),
        session_incarnation: format!("launch-{session}"),
    }
}

fn config(machine: &str) -> Config {
    Config {
        machine: machine.into(),
        url: String::new(),
        token: id(),
        ingress_token: id(),
    }
}

fn client_request(source: &Identity, destination: &Identity) -> Value {
    json!({"schema_version":"agent-session.domain-handover.v1","handover_id":id(),"request_id":id(),"direction":"forward","source":source,"destination":destination,"apply":true,"final":false})
}

struct Http {
    base: String,
    receiver: Arc<Receiver>,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Http {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn listen(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (
        base,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

impl Http {
    async fn open(context: CliContext, tmux: PathBuf, machine: &str) -> Self {
        let receiver = Arc::new(Receiver::fixture(
            context,
            tmux,
            machine,
            Some(config(machine)),
        ));
        let (base, server) = listen(router(receiver.clone())).await;
        Self {
            base,
            receiver,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            server,
        }
    }
    fn binding(&self, caller: &Identity, bytes: &[u8]) -> Value {
        let now = coordination::now_epoch();
        json!({"caller":caller,"owner":PRINCIPAL,"machine":self.receiver.machine,"op":"transfer","body_sha256":coordination::digest_bytes(bytes),"nonce":id(),"issued_at":now,"expires_at":now+15})
    }
    fn post(&self, op: &str, encoded: &str, bytes: Vec<u8>) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/coordination/handover/{op}/v1", self.base))
            .bearer_auth(&self.receiver.bearer)
            .header(
                wire::RELAY,
                &self.receiver.relay.as_ref().unwrap().ingress_token,
            )
            .header(wire::HEADER, encoded)
            .header("content-type", "application/json")
            .body(bytes)
    }
    async fn call(&self, caller: &Identity, body: &Value) -> (u16, Value) {
        let bytes = body.to_string().into_bytes();
        let b = self.binding(caller, &bytes);
        let (status, response) = send(self.post("transfer", &encoded(&b), bytes)).await;
        if status == 200 {
            assert_eq!(response["data"]["nonce"], b["nonce"]);
            assert_eq!(response["data"]["effect_id"], body["effect_id"]);
        }
        (status, response)
    }
}

fn encoded(v: &Value) -> String {
    URL_SAFE_NO_PAD.encode(v.to_string())
}

async fn send(request: reqwest::RequestBuilder) -> (u16, Value) {
    let response = request.send().await.unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let status = response.status().as_u16();
    let bytes = response.bytes().await.unwrap();
    assert!(bytes.len() <= wire::RESPONSE);
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn context(dir: &tempfile::TempDir, machine: &str) -> CliContext {
    CliContext {
        state_dir: dir.path().into(),
        host: Some(machine.into()),
    }
}

#[tokio::test]
async fn handover_rejects_stale_and_unbound_traffic_without_disclosure() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    let caller = identity("c", "caller");
    let req = client_request(&identity("p", "source"), &identity("s", "successor"));
    let body = json!({"request":req,"step":"abort","effect_id":id()});
    let bytes = body.to_string().into_bytes();
    let now = coordination::now_epoch();
    for (key, value) in [
        ("machine", json!("elsewhere")),
        ("owner", json!("foreign")),
        ("op", json!("parent")),
        ("issued_at", json!(now + 1_000)),
        ("expires_at", json!(now)),
        ("expires_at", json!(now + 1_000)),
        ("nonce", json!("invalid")),
        ("body_sha256", json!("changed")),
        ("extra", json!("secret-diagnostic")),
    ] {
        let mut b = http.binding(&caller, &bytes);
        b[key] = value;
        let (status, reply) = send(http.post("transfer", &encoded(&b), bytes.clone())).await;
        assert_eq!(status, 403);
        assert_eq!(reply["error"]["details"], json!({}));
        assert!(!reply.to_string().contains("secret-diagnostic"));
    }
    let b = http.binding(&caller, &bytes);
    for key in [wire::HEADER, wire::RELAY, "authorization"] {
        assert_eq!(
            send(
                http.post("transfer", &encoded(&b), bytes.clone())
                    .header(key, "duplicate")
            )
            .await
            .0,
            403
        );
    }
    for key in ["content-type", "content-encoding", wire::CALLER_HEADER] {
        assert_eq!(
            send(
                http.post("transfer", &encoded(&b), bytes.clone())
                    .header(key, "invalid")
            )
            .await
            .0,
            400
        );
    }
    assert!(!dir.path().join("handover-index.json").exists());
    let (status, result) = send(http.post("transfer", &encoded(&b), bytes.clone())).await;
    assert_eq!(status, 200);
    assert_eq!(result["data"]["state"], "aborted");
    let restarted = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    assert_eq!(
        send(restarted.post("transfer", &encoded(&b), bytes))
            .await
            .0,
        403
    );
    let mut changed = body.clone();
    changed["step"] = json!("commit");
    assert_eq!(
        restarted.call(&caller, &changed).await.1["error"]["code"],
        "handover-binding-conflict"
    );
}

#[tokio::test]
async fn handover_exact_encoded_limits_and_one_byte_more() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    let caller = identity("c", "caller");
    let request = client_request(&identity("p", "source"), &identity("s", "successor"));
    let mut client = request.to_string().into_bytes();
    client.resize(65536, b' ');
    assert!(wire::client(&client, "transfer", &caller, PRINCIPAL).is_ok());
    client.push(b' ');
    assert_eq!(
        wire::client(&client, "transfer", &caller, PRINCIPAL)
            .unwrap_err()
            .status,
        413
    );
    let mut internal = json!({"request":request,"effect_id":id(),"step":"inspect"})
        .to_string()
        .into_bytes();
    internal.resize(262144, b' ');
    let mut binding = http.binding(&caller, &internal).to_string().into_bytes();
    binding.resize(6144, b' ');
    let mut header = URL_SAFE_NO_PAD.encode(binding);
    assert_eq!(header.len(), 8192);
    assert_eq!(
        send(http.post("transfer", &header, internal.clone()))
            .await
            .0,
        200
    );
    header.push('x');
    assert_eq!(
        send(http.post("transfer", &header, internal.clone()))
            .await
            .0,
        431
    );
    internal.push(b' ');
    assert_eq!(
        send(http.post(
            "transfer",
            &encoded(&http.binding(&caller, &internal)),
            internal
        ))
        .await
        .0,
        413
    );
    let mut origin = caller.clone();
    let len = serde_json::to_vec(&origin).unwrap().len();
    origin.session_incarnation.push_str(&"a".repeat(1536 - len));
    assert_eq!(origin::encode(&origin).unwrap().len(), 2048);
    origin.session_incarnation.push('a');
    assert_eq!(origin::encode(&origin).unwrap_err().status, 431);
    let width = 1048576 - encode(json!(""), false).unwrap().len();
    assert_eq!(
        encode(json!("x".repeat(width)), false).unwrap().len(),
        1048576
    );
    assert_eq!(
        encode(json!("x".repeat(width + 1)), false)
            .unwrap_err()
            .cause,
        Some("limit-exceeded")
    );
    assert!(scan::limit(1024).is_ok());
    assert_eq!(
        scan::limit(1025).unwrap_err().cause,
        Some("incomplete-scan")
    );
    assert!(mail_limit(256).is_ok());
    assert_eq!(mail_limit(257).unwrap_err().cause, Some("limit-exceeded"));
}

#[tokio::test]
async fn handover_parent_and_scan_require_a_complete_current_child() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(&dir, "child-owner");
    let http = Http::open(ctx.clone(), "unused".into(), "child-owner").await;
    let caller = identity("c", "caller");
    let source = identity("p", "source");
    let dest = identity("s", "target");
    let child = identity("child-owner", "child");
    use crate::coordination::broker::test_support;
    let mut proof =
        test_support::process_group_identity(test_support::verified_absent_process_group());
    proof["launch_id"] = json!(child.session_incarnation);
    let mut record:crate::SessionRecord=serde_json::from_value(json!({
        "schema_version":crate::SESSION_DOCUMENT_VERSION,"id":child.session_id,"agent":"codex","mode":"interactive","cwd":ctx.state_dir,
        "tmux_session":"fixture","created_at":CREATED,"updated_at":CREATED,"runtime":{"kind":"tmux","tmux_session":"fixture","generation":1,
        "started_at":CREATED,"launch_id":child.session_incarnation},"delete_tmux_identity":proof
    })).unwrap();
    record.lineage = Some(
        crate::lineage::LineageSeed::under(
            "child-owner",
            crate::lineage::SessionRef {
                machine: "old-hint".into(),
                session_id: source.session_id.clone(),
                session_created_at: CREATED.into(),
                session_incarnation: None,
            },
            "operator",
            "cli",
        )
        .finalize(),
    );
    let revision = record.lineage.as_ref().unwrap().parent_revision;
    crate::write_session_record(&ctx, &record).unwrap();
    let request = client_request(&source, &dest);
    let scan = json!({"request":request,"effect_id":id(),"step":"observe","scan":true});
    let (status, response) = http.call(&caller, &scan).await;
    assert_eq!(status, 200, "{response}");
    assert_eq!(response["data"]["scan_complete"], true);
    assert_eq!(
        response["data"]["children"],
        json!([{"child":child,"runtime_generation":1,"if_revision":revision}])
    );
    let first_nonce = response["data"]["nonce"].clone();
    let mut parent = request.clone();
    parent.as_object_mut().unwrap().remove("apply");
    parent.as_object_mut().unwrap().remove("final");
    parent["child"] = json!(child);
    parent["runtime_generation"] = json!(1);
    parent["if_revision"] = json!(revision);
    let mut body = json!({"request":parent,"effect_id":id(),"step":"observe"});
    for step in ["observe", "prepare"] {
        body["step"] = json!(step);
        let bytes = body.to_string().into_bytes();
        let mut b = http.binding(&caller, &bytes);
        b["op"] = json!("parent");
        let (status, reply) = send(http.post("parent", &encoded(&b), bytes)).await;
        if step == "observe" {
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["data"]["lifecycle_enforced"], false);
            assert_eq!(reply["data"]["runtimes"][0]["stopped"], true);
            assert_eq!(reply["data"]["runtimes"][0]["ready"], false);
            record.lineage.as_mut().unwrap().parent_revision += 1;
            crate::write_session_record(&ctx, &record).unwrap();
        } else {
            assert_eq!(status, 409);
            assert_eq!(reply["error"]["code"], "lineage-revision-conflict");
            assert_eq!(
                reply["error"]["details"],
                json!({"current_revision":revision+1})
            );
        }
    }
    assert!(!ctx.state_dir.join("handover-index.json").exists());
    record.lineage = None;
    crate::write_session_record(&ctx, &record).unwrap();
    let (status, last) = http.call(&caller, &scan).await;
    assert_eq!(status, 200);
    assert_eq!(last["data"]["children"], json!([]));
    let log = retention::entries(&http, &request);
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["nonce"], first_nonce);
    assert_eq!(log[0]["complete_scan_children"], 1);
    assert_eq!(log[0]["repeats"][0]["children"], 0);
    assert_eq!(log[0]["repeats"][0]["nonce"], last["data"]["nonce"]);
    assert_ne!(log[0]["repeats"][0]["evidence"], log[0]["evidence"]);
    fs::create_dir(ctx.state_dir.join("sessions/unreadable")).unwrap();
    let (status, response) = http.call(&caller, &scan).await;
    assert_eq!(status, 503);
    assert_eq!(response["error"]["details"]["cause"], "incomplete-scan");
    assert!(response.get("data").is_none());
}

#[tokio::test]
async fn handover_expiry_after_ingress_cannot_publish_a_late_decision() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    let caller = identity("c", "caller");
    let req = client_request(&identity("p", "source"), &identity("s", "successor"));
    let mut body = json!({"request":req,"step":"abort","effect_id":id()});
    let bytes = body.to_string().into_bytes();
    let binding = Binding::decode(
        &encoded(&http.binding(&caller, &bytes)),
        &http.receiver,
        "transfer",
        &bytes,
    )
    .unwrap();
    let late = Instant::now() - Duration::from_secs(15);
    let err = http.receiver.dispatch(binding, &bytes, late).unwrap_err();
    assert_eq!(err.code, "handover-owner-mismatch");
    body["step"] = json!("inspect");
    assert_eq!(http.call(&caller, &body).await.1["data"]["state"], "absent");
    assert!(!dir.path().join("handover-index.json").exists());
}

mod relay;
mod retention;

#[tokio::test]
async fn handover_audit_denials_have_no_unverified_identity_or_raw_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::open(context(&dir, "p"), "unused".into(), "p").await;
    let bytes = b"private diagnostic".to_vec();
    let (status, reply) = send(http.post("transfer", "not-a-binding", bytes)).await;
    assert_eq!(status, 403);
    assert_eq!(reply["error"]["details"], json!({}));
    let file = dir.path().join("handover-denials.json");
    let text = fs::read_to_string(file).unwrap();
    assert!(!text.contains("private diagnostic"));
    assert!(!text.contains("not-a-binding"));
    let audit: Value = serde_json::from_str(&text).unwrap();
    assert!(audit["entries"][0]["operation"].is_null());
    assert_eq!(audit["entries"][0]["result"], "handover-owner-mismatch");
}

#[test]
fn handover_wire_identities_are_objects_and_integer_fields_are_exact() {
    let caller = identity("c", "caller");
    let mut data = client_request(&identity("p", "source"), &identity("s", "successor"));
    let parse = |value: &Value, route: &str| {
        wire::client(value.to_string().as_bytes(), route, &caller, PRINCIPAL)
    };
    let mut wrong = data.clone();
    wrong["source"] = json!(["p", "source", CREATED, "launch-source"]);
    assert_eq!(parse(&wrong, "transfer").unwrap_err().status, 400);
    data.as_object_mut().unwrap().remove("apply");
    data.as_object_mut().unwrap().remove("final");
    data["child"] = json!(identity("c", "child"));
    data["runtime_generation"] = json!(u64::MAX);
    data["if_revision"] = json!(u64::MAX);
    let child = parse(&data, "parent").unwrap().0.child.unwrap();
    assert_eq!(
        (child.runtime_generation, child.if_revision),
        (u64::MAX, u64::MAX)
    );
    for wrong in [json!(1.5), json!(-1), Value::Null, json!("1")] {
        data["if_revision"] = wrong;
        assert_eq!(parse(&data, "parent").unwrap_err().status, 400);
    }
}

#[tokio::test]
async fn handover_full_nonce_store_never_evicts_a_live_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(&tmp, "p");
    let http = Http::open(context.clone(), "unused".into(), "p").await;
    let caller = identity("origin", "caller");
    let request = client_request(&identity("p", "source"), &identity("s", "successor"));
    let path = context.state_dir.join("handover-nonces.json");
    let until = coordination::now_epoch() + 15;
    let nonces: BTreeMap<_, _> = (0..8191).map(|_| (id(), until)).collect();
    nils_common::fs::write_atomic(&path, &serde_json::to_vec(&nonces).unwrap(), 0o600).unwrap();
    let body = json!({"request":request,"effect_id":id(),"step":"inspect"});
    assert_eq!(http.call(&caller, &body).await.0, 200);
    let full = fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<BTreeMap<String, i64>>(&full)
            .unwrap()
            .len(),
        8192
    );
    let (status, reply) = http.call(&caller, &body).await;
    assert_eq!(status, 503);
    assert_eq!(reply["error"]["details"]["cause"], "limit-exceeded");
    assert_eq!(fs::read(&path).unwrap(), full);
}
