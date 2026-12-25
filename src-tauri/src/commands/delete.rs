//! Deleting an identity from this computer, and removing its records from
//! DNS first if the user wants that.

use serde::Serialize;
use tauri::State;

use crate::commands::identity::record_closed_gate;
use crate::error::{CommandError, CommandResult};
use crate::state::{AppState, sanitize_username};

/// What removing the unlocked identity's records from DNS did.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UnpublishResult {
    /// Names whose records of this identity are gone.
    pub removed: Vec<String>,
    /// Names where a record of this identity may still be published.
    pub left: Vec<String>,
}

/// Remove every record the unlocked identity published. Records other
/// people put at its names, such as messages waiting in its mailbox, stay.
#[tauri::command]
pub async fn unpublish_active_identity(
    state: State<'_, AppState>,
) -> CommandResult<UnpublishResult> {
    unpublish_active(&state).await
}

pub(crate) async fn unpublish_active(state: &AppState) -> CommandResult<UnpublishResult> {
    let client = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        if !active.publish_configured {
            return Err(CommandError::new(
                "publish_unconfigured",
                "This identity has no node to publish to, so there is nothing to remove from DNS.",
            ));
        }
        active.client.clone()
    };
    let report = client.unpublish_identity().await?;
    let (removed, left): (Vec<_>, Vec<_>) = report.deletes.into_iter().partition(|(_, ok)| *ok);
    Ok(UnpublishResult {
        removed: removed.into_iter().map(|(name, _)| name).collect(),
        left: left.into_iter().map(|(name, _)| name).collect(),
    })
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct DeleteIdentityArgs {
    pub username: String,
}

/// Delete an identity from this computer: its keys, messages, contacts,
/// settings and login key. Locks it first if it is unlocked. Other
/// identities are not touched.
#[tauri::command]
pub async fn delete_identity(
    args: DeleteIdentityArgs,
    state: State<'_, AppState>,
) -> CommandResult<()> {
    delete_local(&state, &args.username).await
}

pub(crate) async fn delete_local(state: &AppState, username: &str) -> CommandResult<()> {
    let username = sanitize_username(username)?;
    let index = state.load_index().map_err(CommandError::from)?;
    if !index.identities.iter().any(|e| e.username == username) {
        return Err(CommandError::new(
            "not_found",
            format!("There is no identity {username} on this computer."),
        ));
    }

    // Lock it first, so nothing writes to its files while they go.
    let is_it =
        |a: &Option<crate::state::ActiveClient>| a.as_ref().is_some_and(|a| a.username == username);
    if is_it(&*state.active.read().await) {
        record_closed_gate(state).await;
        let mut active = state.active.write().await;
        if is_it(&active) {
            *active = None;
        }
    }

    let dir = state.identity_dir(&username);
    crate::tsig_secret::delete(&dir, &username)?;
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(CommandError::new(
                "io",
                format!("removing {}: {e}", dir.display()),
            ));
        }
    }

    // Last, so a delete that failed above still shows in the list and can
    // be tried again.
    let mut index = state.load_index().map_err(CommandError::from)?;
    index.identities.retain(|e| e.username != username);
    if index.active.as_deref() == Some(username.as_str()) {
        index.active = None;
    }
    state.save_index(&index).map_err(CommandError::from)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::identity::{make_test_state, unlock_for_test};

    async fn make(state: &AppState, username: &str) {
        unlock_for_test(state, username, "dmp.dnsmesh.io").await;
    }

    fn listed(state: &AppState) -> Vec<String> {
        state
            .load_index()
            .unwrap()
            .identities
            .into_iter()
            .map(|e| e.username)
            .collect()
    }

    #[tokio::test]
    async fn a_deleted_identity_is_gone_from_the_list_and_the_disk() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        make(&state, "bob").await;
        assert!(state.identity_dir("alice").is_dir());

        delete_local(&state, "alice").await.unwrap();

        assert_eq!(listed(&state), vec!["bob".to_string()]);
        assert!(!state.identity_dir("alice").exists());
        assert!(state.identity_dir("bob").is_dir(), "bob is not touched");
    }

    #[tokio::test]
    async fn other_identities_still_unlock_after_a_delete() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        make(&state, "bob").await;
        delete_local(&state, "alice").await.unwrap();
        make(&state, "bob").await;
        let guard = state.active.read().await;
        assert_eq!(guard.as_ref().unwrap().username, "bob");
    }

    #[tokio::test]
    async fn deleting_the_unlocked_identity_locks_it() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        delete_local(&state, "alice").await.unwrap();
        assert!(state.active.read().await.is_none());
        assert_eq!(state.load_index().unwrap().active, None);
    }

    #[tokio::test]
    async fn deleting_another_identity_leaves_the_unlocked_one_unlocked() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        make(&state, "bob").await;
        delete_local(&state, "alice").await.unwrap();
        assert_eq!(state.active.read().await.as_ref().unwrap().username, "bob");
        assert_eq!(state.load_index().unwrap().active.as_deref(), Some("bob"));
    }

    #[tokio::test]
    async fn the_login_key_goes_with_it() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        let dir = state.identity_dir("alice");
        crate::tsig_secret::store(&dir, "alice", b"login-key", &[7u8; 32]).unwrap();
        delete_local(&state, "alice").await.unwrap();
        let left = crate::tsig_secret::peek(&dir, "alice", &[7u8; 32], None).unwrap();
        assert_eq!(left, None);
    }

    #[tokio::test]
    async fn an_unknown_identity_is_refused_and_nothing_goes() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        let err = delete_local(&state, "carol").await.unwrap_err();
        assert_eq!(err.kind, "not_found");
        assert_eq!(listed(&state), vec!["alice".to_string()]);
    }

    #[tokio::test]
    async fn a_name_that_leaves_the_folder_is_refused() {
        let (state, dir) = make_test_state();
        make(&state, "alice").await;
        let outside = dir.path().parent().unwrap().join("keep-me");
        std::fs::create_dir_all(&outside).unwrap();
        let err = delete_local(&state, "../keep-me").await.unwrap_err();
        assert_eq!(err.kind, "validation");
        assert!(outside.is_dir());
        std::fs::remove_dir_all(&outside).unwrap();
    }

    /// Alice unlocked in `state`, publishing to `store`.
    async fn alice_on(state: &AppState, store: &std::sync::Arc<dnsmesh_net::InMemoryDnsStore>) {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let client = dnsmesh_client::DmpClient::new(dnsmesh_client::DmpClientConfig {
            username: "alice".into(),
            passphrase: "passphrase-for-alice".into(),
            domain: "mesh.example".into(),
            kdf_salt: Some(b"alice-salt-0123456789".to_vec()),
            db_path: None,
            writer: store.clone(),
            reader: store.clone(),
            rotation_chain_enabled: false,
        })
        .await
        .unwrap();
        client.publish_identity(true).await.unwrap();
        client.refresh_prekeys(3, 0).await.unwrap();
        *state.active.write().await = Some(crate::state::ActiveClient {
            client: Arc::new(client),
            username: "alice".into(),
            name: "alice".into(),
            domain: "mesh.example".into(),
            publish_configured: true,
            refreshable_reader: Arc::new(crate::state::RefreshableReader::new(store.clone())),
            claim_via: Vec::new(),
            in_use: Arc::new(AtomicBool::new(true)),
        });
    }

    #[tokio::test]
    async fn removing_from_dns_takes_the_records_away() {
        use dnsmesh_net::DnsRecordReader;
        let (state, _dir) = make_test_state();
        let store = std::sync::Arc::new(dnsmesh_net::InMemoryDnsStore::new());
        alice_on(&state, &store).await;
        let id_name = dnsmesh_core::identity::identity_domain("alice", "mesh.example");
        let pk_name = dnsmesh_core::prekeys::prekey_rrset_name("alice", "mesh.example");
        assert!(
            !store
                .query_txt_record(&id_name)
                .await
                .unwrap()
                .unwrap_or_default()
                .is_empty()
        );

        let out = unpublish_active(&state).await.unwrap();

        assert!(out.removed.contains(&id_name), "{out:?}");
        assert!(out.removed.contains(&pk_name), "{out:?}");
        assert!(!out.left.contains(&id_name), "{out:?}");
        assert!(
            store
                .query_txt_record(&id_name)
                .await
                .unwrap()
                .unwrap_or_default()
                .is_empty()
        );
        assert!(
            store
                .query_txt_record(&pk_name)
                .await
                .unwrap()
                .unwrap_or_default()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn removing_from_dns_needs_an_unlocked_identity() {
        let (state, _dir) = make_test_state();
        let err = unpublish_active(&state).await.unwrap_err();
        assert_eq!(err.kind, CommandError::not_initialized().kind);
    }

    #[tokio::test]
    async fn removing_from_dns_needs_a_node_to_remove_it_from() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        let err = unpublish_active(&state).await.unwrap_err();
        assert_eq!(err.kind, "publish_unconfigured");
    }
}
