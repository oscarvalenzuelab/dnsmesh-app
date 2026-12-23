//! The "not in use here" flag has to survive every rewrite of an
//! identity's config. Saving settings rewrites the whole file, so a field
//! it forgets to carry is silently reset, and a copied computer would
//! start writing as soon as the user saved an unrelated setting.

use dnsmesh_app_lib::commands::identity::{UpdatePublishArgs, update_publish_config};
use dnsmesh_app_lib::state::{AppState, IdentityConfig};
use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};

#[tokio::test]
async fn update_publish_config_keeps_the_flag() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(AppState::new(dir.path().to_path_buf()))
        .build(mock_context(noop_assets()))
        .expect("mock app builds");
    let state = app.state::<AppState>();
    state
        .save_identity_config(
            "alice",
            &IdentityConfig {
                not_in_use_here: true,
                ..IdentityConfig::default()
            },
        )
        .unwrap();

    update_publish_config(
        UpdatePublishArgs {
            username: "alice".into(),
            publish: None,
            resolvers: Some(vec!["1.1.1.1".into()]),
            claim_via: None,
        },
        app.state(),
    )
    .await
    .expect("saving resolvers needs no unlock");

    let cfg = state.load_identity_config("alice").unwrap();
    assert_eq!(cfg.resolvers.as_deref(), Some(&["1.1.1.1".to_string()][..]));
    assert!(
        cfg.not_in_use_here,
        "saving settings reset the flag, so this copy would start writing"
    );
}
