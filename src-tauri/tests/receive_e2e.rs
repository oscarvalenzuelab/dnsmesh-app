//! A message check that outlives the unlocked session.
//!
//! Drives the real commands against an in-memory DNS store, so nothing here
//! touches the network.

use std::sync::Arc;

use async_trait::async_trait;
use dnsmesh_app_lib::commands::identity::{InitOrUnlockArgs, init_or_unlock, lock_identity};
use dnsmesh_app_lib::commands::inbox::inbox_load;
use dnsmesh_app_lib::commands::messaging::receive_messages;
use dnsmesh_app_lib::state::AppState;
use dnsmesh_client::{Contact, DmpClient, DmpClientConfig};
use dnsmesh_net::{DnsRecordReader, InMemoryDnsStore, NetError};
use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tokio::sync::Semaphore;

const ZONE: &str = "dmp.example.com";

/// Holds every lookup until the test opens the gate.
struct GatedReader {
    store: Arc<InMemoryDnsStore>,
    started: Semaphore,
    gate: Semaphore,
}

#[async_trait]
impl DnsRecordReader for GatedReader {
    async fn query_txt_record(&self, name: &str) -> Result<Option<Vec<String>>, NetError> {
        self.started.add_permits(1);
        let _open = self.gate.acquire().await.unwrap();
        self.store.query_txt_record(name).await
    }
}

fn key_bytes(hex: &str) -> [u8; 32] {
    hex::decode(hex).unwrap().try_into().unwrap()
}

fn unlock(username: &str) -> InitOrUnlockArgs {
    InitOrUnlockArgs {
        username: username.to_string(),
        passphrase: "correct horse battery staple".to_string(),
        domain: Some(ZONE.to_string()),
        confirm_pin_verifier: false,
    }
}

/// The SDK delivers a message once. If the user locks and opens another
/// identity while a check is running, what it picked up must still be in the
/// first identity's inbox, and only there.
#[tokio::test(flavor = "multi_thread")]
async fn message_received_after_a_switch_is_saved_to_its_own_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(AppState::new(dir.path().to_path_buf()))
        .build(mock_context(noop_assets()))
        .unwrap();
    let store = Arc::new(InMemoryDnsStore::new());
    let reader = Arc::new(GatedReader {
        store: store.clone(),
        started: Semaphore::new(0),
        gate: Semaphore::new(0),
    });

    init_or_unlock(unlock("alice"), app.state()).await.unwrap();
    let alice = {
        let state = app.state::<AppState>();
        let guard = state.active.read().await;
        let active = guard.as_ref().unwrap();
        active.refreshable_reader.replace(reader.clone());
        Contact {
            username: "alice".to_string(),
            x25519_pk: key_bytes(&active.client.x25519_public_key_hex()),
            ed25519_spk: key_bytes(&active.client.ed25519_signing_public_key_hex()),
            domain: ZONE.to_string(),
        }
    };

    let sender = DmpClient::new(DmpClientConfig {
        username: "carol".to_string(),
        passphrase: "another passphrase".to_string(),
        domain: ZONE.to_string(),
        kdf_salt: Some(b"carol-test-salt-".to_vec()),
        db_path: None,
        writer: store.clone(),
        reader: store,
        rotation_chain_enabled: false,
    })
    .await
    .unwrap();
    sender.add_contact(alice).await.unwrap();
    sender
        .send_message("alice", b"do not lose me")
        .await
        .unwrap();

    let handle = app.handle().clone();
    let check = tokio::spawn(async move { receive_messages(handle.state()).await });
    reader.started.acquire().await.unwrap().forget();

    lock_identity(app.state()).await.unwrap();
    init_or_unlock(unlock("bob"), app.state()).await.unwrap();
    reader.gate.add_permits(1);
    assert_eq!(check.await.unwrap().unwrap().len(), 1);

    assert!(inbox_load(app.state()).await.unwrap().is_empty());
    init_or_unlock(unlock("alice"), app.state()).await.unwrap();
    let rows = inbox_load(app.state()).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].plaintext_utf8, "do not lose me");
    assert!(!rows[0].read);
}
