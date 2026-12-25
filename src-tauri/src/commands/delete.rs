//! Deleting an identity from this computer, and removing its records from
//! DNS first if the user wants that.

use serde::Serialize;
use tauri::State;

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
    args: UnpublishArgs,
    state: State<'_, AppState>,
) -> CommandResult<UnpublishResult> {
    unpublish_active(&state, &args.username).await
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct UnpublishArgs {
    /// The identity the user asked about. Refused unless it is the open one.
    pub username: String,
}

pub(crate) async fn unpublish_active(
    state: &AppState,
    username: &str,
) -> CommandResult<UnpublishResult> {
    let client = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        if active.username != username {
            return Err(CommandError::new(
                "identity_changed",
                "The open identity changed. Nothing was removed from DNS.",
            ));
        }
        if !active.publish_configured {
            return Err(CommandError::new(
                "publish_unconfigured",
                "This identity is not set up to publish to a node, so this computer cannot remove its records from DNS.",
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

    // Held to the end, so deletes happen one at a time and the list each
    // one saves already has the others' changes.
    let mut active = state.active.write().await;
    if active.as_ref().is_some_and(|a| a.username == username)
        && let Some(open) = active.take()
    {
        // Lock it first. Background jobs may hold copies of its client;
        // closing its gate stops those writing to DNS again.
        open.in_use
            .store(false, std::sync::atomic::Ordering::SeqCst);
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
    drop(active);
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
        let bobs_db = std::fs::read(state.identity_db_path("bob")).unwrap();
        let marker = state.identity_dir("bob").join("marker");
        std::fs::write(&marker, b"bob's").unwrap();
        delete_local(&state, "alice").await.unwrap();
        assert!(!state.identity_dir("alice").exists());
        assert_eq!(std::fs::read(&marker).unwrap(), b"bob's");
        assert_eq!(
            std::fs::read(state.identity_db_path("bob")).unwrap(),
            bobs_db
        );
        // No zone given: this only opens an identity that is already here.
        crate::commands::identity::unlock_existing_for_test(&state, "bob").await;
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
        assert!(!state.identity_dir("alice").exists());
        assert_eq!(state.active.read().await.as_ref().unwrap().username, "bob");
        assert_eq!(state.load_index().unwrap().active.as_deref(), Some("bob"));
    }

    #[tokio::test]
    async fn the_login_key_goes_with_it() {
        let (state, _dir) = make_test_state();
        // A name no other test uses: the test credential store is shared.
        make(&state, "keyholder").await;
        let dir = state.identity_dir("keyholder");
        crate::tsig_secret::store(&dir, "keyholder", b"login-key", &[7u8; 32]).unwrap();
        let before = crate::tsig_secret::peek(&dir, "keyholder", &[7u8; 32], None).unwrap();
        assert_eq!(before.as_deref(), Some(&b"login-key"[..]));
        delete_local(&state, "keyholder").await.unwrap();
        let left = crate::tsig_secret::peek(&dir, "keyholder", &[7u8; 32], None).unwrap();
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
        // A sibling of the identities folder, unique to this run.
        let outside = tempfile::Builder::new()
            .tempdir_in(dir.path().parent().unwrap())
            .unwrap();
        let name = outside.path().file_name().unwrap().to_str().unwrap();
        let err = delete_local(&state, &format!("../{name}"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, "validation");
        assert!(outside.path().is_dir());
    }

    /// Alice unlocked in `state`, listed, and publishing to `store` through
    /// the in-use gate, the way the app runs her. Returns her client.
    async fn alice_on(
        state: &AppState,
        store: &std::sync::Arc<dnsmesh_net::InMemoryDnsStore>,
    ) -> std::sync::Arc<dnsmesh_client::DmpClient> {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let gate = Arc::new(AtomicBool::new(true));
        let writer: Arc<dyn dnsmesh_net::DnsRecordWriter> =
            Arc::new(dnsmesh_net::GatedWriter::new(store.clone(), gate.clone()));
        let client = dnsmesh_client::DmpClient::new(dnsmesh_client::DmpClientConfig {
            username: "alice".into(),
            passphrase: "passphrase-for-alice".into(),
            domain: "mesh.example".into(),
            kdf_salt: Some(b"alice-salt-0123456789".to_vec()),
            db_path: None,
            writer,
            reader: store.clone(),
            rotation_chain_enabled: false,
        })
        .await
        .unwrap();
        client.publish_identity(true).await.unwrap();
        client.refresh_prekeys(3, 0).await.unwrap();
        let client = Arc::new(client);
        let mut index = state.load_index().unwrap();
        index.identities.push(crate::state::IdentityIndexEntry::new(
            "alice".into(),
            "mesh.example".into(),
            "alice",
        ));
        index.active = Some("alice".into());
        state.save_index(&index).unwrap();
        std::fs::create_dir_all(state.identity_dir("alice")).unwrap();
        *state.active.write().await = Some(crate::state::ActiveClient {
            client: client.clone(),
            username: "alice".into(),
            name: "alice".into(),
            domain: "mesh.example".into(),
            publish_configured: true,
            refreshable_reader: Arc::new(crate::state::RefreshableReader::new(store.clone())),
            claim_via: Vec::new(),
            in_use: gate,
        });
        client
    }

    /// Every name in `store` with its records, to compare whole.
    async fn everything(store: &dnsmesh_net::InMemoryDnsStore) -> Vec<(String, Vec<String>)> {
        use dnsmesh_net::DnsRecordReader;
        let mut out = Vec::new();
        for name in store.list_names() {
            let mut records = store
                .query_txt_record(&name)
                .await
                .unwrap()
                .unwrap_or_default();
            records.sort();
            out.push((name, records));
        }
        out.sort();
        out
    }

    #[tokio::test]
    async fn removing_from_dns_refuses_when_another_identity_is_open() {
        let (state, _dir) = make_test_state();
        let store = std::sync::Arc::new(dnsmesh_net::InMemoryDnsStore::new());
        alice_on(&state, &store).await;
        let before = everything(&store).await;
        assert_ne!(before, Vec::new());
        let err = unpublish_active(&state, "bob").await.unwrap_err();
        assert_eq!(err.kind, "identity_changed");
        assert_eq!(
            everything(&store).await,
            before,
            "nothing of alice's was removed"
        );
    }

    #[tokio::test]
    async fn after_a_delete_a_copy_of_its_client_cannot_write() {
        let (state, _dir) = make_test_state();
        let store = std::sync::Arc::new(dnsmesh_net::InMemoryDnsStore::new());
        let held_by_a_job = alice_on(&state, &store).await;
        held_by_a_job.publish_identity(true).await.unwrap();

        delete_local(&state, "alice").await.unwrap();

        assert!(held_by_a_job.publish_identity(true).await.is_err());
    }

    #[tokio::test]
    async fn removing_from_dns_takes_the_records_away() {
        use dnsmesh_net::DnsRecordReader;
        let (state, _dir) = make_test_state();
        let store = std::sync::Arc::new(dnsmesh_net::InMemoryDnsStore::new());
        alice_on(&state, &store).await;
        let id_name = dnsmesh_core::identity::identity_domain("alice", "mesh.example");
        let pk_name = dnsmesh_core::prekeys::prekey_rrset_name("alice", "mesh.example");
        let records = |name: String| {
            let store = store.clone();
            async move {
                store
                    .query_txt_record(&name)
                    .await
                    .unwrap()
                    .unwrap_or_default()
            }
        };
        assert_ne!(records(id_name.clone()).await, Vec::<String>::new());
        assert_ne!(records(pk_name.clone()).await, Vec::<String>::new());

        let out = unpublish_active(&state, "alice").await.unwrap();

        assert!(out.removed.contains(&id_name), "{out:?}");
        assert!(out.removed.contains(&pk_name), "{out:?}");
        assert!(!out.left.contains(&id_name), "{out:?}");
        assert_eq!(records(id_name).await, Vec::<String>::new());
        assert_eq!(records(pk_name).await, Vec::<String>::new());
    }

    #[tokio::test]
    async fn removing_from_dns_needs_an_unlocked_identity() {
        let (state, _dir) = make_test_state();
        let err = unpublish_active(&state, "alice").await.unwrap_err();
        assert_eq!(err.kind, CommandError::not_initialized().kind);
    }

    #[tokio::test]
    async fn removing_from_dns_needs_a_node_to_remove_it_from() {
        let (state, _dir) = make_test_state();
        make(&state, "alice").await;
        let err = unpublish_active(&state, "alice").await.unwrap_err();
        assert_eq!(err.kind, "publish_unconfigured");
    }
}
