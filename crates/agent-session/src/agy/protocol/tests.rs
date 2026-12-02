use super::*;
use pretty_assertions::assert_eq;
use tokio::io::BufReader;

#[tokio::test]
async fn permission_without_reject_once_is_cancelled_and_fences_control() {
    for options in [
        json!([{"kind":"allow_once","optionId":"allow"}]),
        json!([{"kind":"reject_once","optionId":""}]),
        json!([
            {"kind":"reject_once","optionId":"shared"},
            {"kind":"allow_once","optionId":"shared"}
        ]),
    ] {
        let mut provider_input = Vec::new();
        let error = handle_provider_message(
            &mut provider_input,
            &json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "session/request_permission",
                "params": {"options": options},
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "agy-acp-permission-unverified");
        assert_eq!(
            serde_json::from_slice::<Value>(&provider_input).unwrap(),
            json!({"jsonrpc":"2.0","id":21,"result":{"outcome":{"outcome":"cancelled"}}})
        );
    }
}

#[tokio::test]
async fn provider_cannot_use_client_terminal_capabilities() {
    let mut provider_input = Vec::new();
    handle_provider_message(
        &mut provider_input,
        &json!({"jsonrpc":"2.0","id":22,"method":"terminal/create"}),
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&provider_input).unwrap(),
        json!({"jsonrpc":"2.0","id":22,"error":{"code":-32601,"message":"Method not available"}})
    );
}

#[tokio::test]
async fn either_provider_mode_update_can_fence_a_ready_bridge() {
    for update in [
        json!({"sessionUpdate":"current_mode_update","currentModeId":"auto"}),
        json!({"sessionUpdate":"config_option_update","configOptions":[
            {"id":"mode","type":"select","currentValue":"auto"}
        ]}),
    ] {
        let payload = format!(
            "{}\n",
            json!({"jsonrpc":"2.0","method":"session/update","params":{
                "sessionId":"fixture-session","update":update
            }})
        );
        let mut provider_output = BufReader::new(payload.as_bytes());
        let mut provider_input = Vec::new();
        let error = drain(
            &mut provider_input,
            &mut provider_output,
            "fixture-session",
            "plan",
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "agy-restricted-mode-unverified", "{update}");
        assert!(provider_input.is_empty());
    }
}
