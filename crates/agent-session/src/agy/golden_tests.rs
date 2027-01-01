use super::*;
use pretty_assertions::assert_eq;
use serde_json::Value;

fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(frame: Value) {
    let decoded = serde_json::from_value::<T>(frame.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), frame);
}

#[test]
fn golden_control_frames() {
    let binding = json!({"launch_id":"launch", "generation":2, "cwd":"/workspace"});
    for operation in [
        "inspect",
        "interrupt",
        "readiness",
        "reserve_retirement",
        "ready_worker",
        "clear",
    ] {
        round_trip::<control::Request>(json!({
            "operation":operation, "binding":binding, "conversation_id":"conversation"
        }));
    }
    round_trip::<control::Request>(json!({
        "operation":"reserve_shell", "binding":binding, "conversation_id":"conversation",
        "device":1, "inode":2
    }));
    round_trip::<control::Request>(json!({
        "operation":"send", "binding":binding, "conversation_id":"conversation",
        "text":"prompt", "wait_ms":250
    }));
    for frame in [
        json!({"outcome":"ready","status":{
            "model":null, "binding":binding, "conversation_id":"conversation",
            "processes":{"bridge":{"pid":11,"start_time":22},"child":{"pid":33,"start_time":44}}
        }}),
        json!({"outcome":"invalid_binding"}),
        json!({"outcome":"interrupted","result":"completed"}),
        json!({"outcome":"refused","refusal":"outcome_unknown"}),
        json!({"outcome":"readiness","view":"needs_worker"}),
        json!({"outcome":"sent","confirmation":"provider_work"}),
        json!({"outcome":"send_refused","refusal":"unconfirmed"}),
        json!({"outcome":"send_refused","refusal":{"quota_exhausted":{"resets_at":null}}}),
        json!({"outcome":"cleared","conversation_id":"new","model":null}),
        json!({"outcome":"clear_refused","refusal":"target_changed"}),
    ] {
        round_trip::<control::Response>(frame);
    }
    assert!(
        serde_json::from_value::<control::Request>(json!({
            "operation":"inspect","binding":binding,"conversation_id":null,"extra":true
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<control::Response>(json!({
            "outcome":"readiness","view":"idle","extra":true
        }))
        .is_err()
    );
}

#[test]
fn golden_runtime_keys_socket_and_bridge_command() {
    let fixture = nils_test_support::fixture::Fixture::new();
    let mut context = CliContext {
        state_dir: fixture.temp_dir().join("state"),
        host: None,
    };
    let record = record_without_agy_process_identity(&context, fixture.temp_dir());
    context.state_dir = "/state".into();
    assert_eq!(
        control::socket_name(&context, &record).unwrap(),
        "ag-5ad4088e82f8e566.sock"
    );
    let mut command = Command::new("tmux");
    add_bridge_command(&mut command, &context.state_dir, &record).unwrap();
    assert_eq!(
        command.get_args().skip(1).collect::<Vec<_>>(),
        [
            "--state-dir",
            "/state",
            "agy-acp-bridge",
            "--id",
            "agy-fixture"
        ]
    );
    assert_eq!(
        [
            SOCKET_KEY,
            MODEL_KEY,
            HOME_KEY,
            BINARY_KEY,
            VERSION_KEY,
            CREDITS_KEY,
            PROCESS_KEY,
            account::ACCOUNT_KEY,
            resume::LOAD_KEY,
            shell::CAPABILITY,
            clear::CAPABILITY,
            retire::CAPABILITY,
            crate::structured_runtime::delivery::CAPABILITY
        ],
        [
            "agy_acp_socket",
            "agy_acp_model",
            "agy_acp_home",
            "agy_acp_binary",
            "agy_acp_version",
            "agy_acp_credits",
            "agy_acp_processes",
            "agy_account",
            "agy_acp_load",
            "agy_shell_v1",
            "agy_clear_v1",
            "agy_retire_v1",
            "agy_delivery_v1"
        ]
    );
}

#[test]
fn golden_projected_event_ids() {
    let h = turn_tests::harness_with(send_tests::PROVIDER);
    h.touch("silent-until-finish");
    h.start_with("agy-events", &[]);
    h.wait_phase("agy-events", "working");
    let started = send_tests::wait_journal_row(&h, "agy-events", "turn_started");
    let record = crate::load_session_record(&h.context, "agy-events").unwrap();
    let turn = crate::activity::projected_provider_identifier(
        &record.runtime.unwrap().launch_id,
        AgentKind::Agy,
        "turn",
        "agy-100",
    )
    .unwrap();
    assert_eq!(started["event"]["provider_turn_id"], turn);
    assert_eq!(
        started["event"]["event_id"],
        "agy:f9bff36a-8b35-4a34-8be3-706623580c78:100:1"
    );
    h.touch("finish");
    let ended = send_tests::wait_journal_row(&h, "agy-events", "turn_completed");
    assert_eq!(ended["event"]["provider_turn_id"], turn);
    assert_eq!(
        ended["event"]["event_id"],
        "agy:f9bff36a-8b35-4a34-8be3-706623580c78:100:2"
    );
}

#[test]
fn golden_control_refusals_and_conversation_identity() {
    assert_eq!(
        [
            control::invalid_binding().code(),
            control::invalid_peer().code(),
            control::unavailable().code()
        ],
        [
            "agy-runtime-binding-invalid",
            "agy-bridge-peer-unverified",
            "agy-bridge-unavailable"
        ]
    );
    assert!(protocol::valid_conversation_id(RESUME_ID));
    assert!(!protocol::valid_conversation_id(&RESUME_ID.to_uppercase()));
    assert!(!protocol::valid_conversation_id(
        &uuid::Uuid::nil().to_string()
    ));
}
