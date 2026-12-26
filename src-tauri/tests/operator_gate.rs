//! `register_tsig` refuses a node the zone's remembered operator does not
//! vouch for, before it contacts the node at all.
//!
//! The zone is under `.invalid`, which never resolves, so the heartbeat
//! lookup finds nothing whether or not this machine has a network, and the
//! endpoint is a closed local port, so a gate that let the call through
//! would fail with a different kind: `registration_failed` from the node
//! request instead of `operator_untrusted`.

use dnsmesh_app_lib::commands::nodes::register_tsig;
use dnsmesh_app_lib::node_pins::{OperatorPin, PinStore};
use dnsmesh_app_lib::state::AppState;
use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};

const ZONE: &str = "pin-test.invalid";
const ENDPOINT: &str = "https://127.0.0.1:9";

#[tokio::test]
async fn a_node_nobody_vouches_for_is_refused_before_it_is_contacted() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(AppState::new(dir.path().to_path_buf()))
        .build(mock_context(noop_assets()))
        .expect("mock app builds");

    let err = register_tsig(
        app.state(),
        ENDPOINT.to_string(),
        format!("alice@{ZONE}"),
        "irrelevant passphrase".to_string(),
        None,
    )
    .await
    .expect_err("an unverified node must be refused");
    assert_eq!(err.kind, "operator_untrusted", "{err:?}");
    let token = err.details.as_ref().unwrap()["trust_token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(token, format!("{ZONE}|endpoint:{ENDPOINT}"));

    // A pinned zone keeps its pin when refused.
    PinStore::at_root(dir.path())
        .put(
            ZONE,
            OperatorPin {
                operator_spk_hex: "aa".into(),
                endpoint: "https://a.example".into(),
                pinned_at: 1,
            },
        )
        .unwrap();
    let err = register_tsig(
        app.state(),
        ENDPOINT.to_string(),
        format!("alice@{ZONE}"),
        "irrelevant passphrase".to_string(),
        None,
    )
    .await
    .expect_err("still refused");
    assert_eq!(err.kind, "operator_untrusted");
    assert_eq!(
        PinStore::at_root(dir.path())
            .get(ZONE)
            .unwrap()
            .unwrap()
            .operator_spk_hex,
        "aa"
    );

    // With the token the gate opens, and the call goes on to the node,
    // which is not there: a different failure, so the gate was passed.
    let err = register_tsig(
        app.state(),
        ENDPOINT.to_string(),
        format!("alice@{ZONE}"),
        "irrelevant passphrase".to_string(),
        Some(token),
    )
    .await
    .expect_err("the node is not there");
    // The challenge request is the first thing sent to a node, so failing
    // there means the gate let the call reach the node and nothing earlier
    // stopped it.
    assert_eq!(err.kind, "registration_failed", "{err:?}");
    assert_eq!(
        err.details.as_ref().unwrap()["stage"],
        "challenge",
        "{err:?}"
    );
}
