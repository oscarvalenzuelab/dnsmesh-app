//! Keep the active identity's prekeys published without a button.
//!
//! A recipient with no live prekey can only be written to with their
//! long-term key, which has no forward secrecy, so senders are asked first.
//! The app refreshes on unlock and every few hours while it stays open, and
//! only on the computer in use: a refresh from any other computer would
//! replace the prekeys of the one that holds the account.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use dnsmesh_client::{ClientError, DmpClient};
use dnsmesh_net::{DnsRecordReader, NetError};
use serde::Serialize;
use tauri::State;

use crate::commands::identity::persist_not_in_use;
use crate::commands::identity_health::{PrekeyHealth, check_identity_health};
use crate::error::{CommandError, CommandResult};
use crate::state::AppState;

/// Refresh when fewer than this many prekeys are live in DNS.
const MIN_LIVE_PREKEYS: usize = 10;
/// Refresh when the last live prekey runs out within this many seconds.
const REFRESH_MARGIN_SECONDS: u64 = 2 * 86_400;
/// How many prekeys an automatic refresh makes.
const AUTO_REFRESH_COUNT: u32 = 50;

/// What an automatic prekey refresh did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AutoRefreshResult {
    /// New prekeys were published. `published` is how many DNS now holds.
    Refreshed { published: u32 },
    /// Enough prekeys are live for a while yet; nothing was written.
    Fresh,
    /// Nothing unlocked, or this identity has no publish block.
    Skipped,
    /// This computer is not the one in use for the account. Nothing was
    /// written.
    NotInUse,
    /// The check or the refresh failed. The warning stays up.
    Failed { reason: String },
}

/// Whether the prekeys in DNS, with these signed expiries, need a refresh.
fn needs_refresh(expiries: &[u64], now: u64) -> bool {
    let live: Vec<u64> = expiries.iter().copied().filter(|&e| e >= now).collect();
    let last = live.iter().copied().max().unwrap_or(0);
    live.len() < MIN_LIVE_PREKEYS || last < now.saturating_add(REFRESH_MARGIN_SECONDS)
}

/// Check DNS and refresh the prekeys if they are few or running out.
pub(crate) async fn refresh_if_due(
    client: &DmpClient,
    reader: &dyn DnsRecordReader,
    name: &str,
    domain: &str,
    signing_key: &[u8; 32],
    now: u64,
) -> AutoRefreshResult {
    let health = check_identity_health(reader, name, domain, signing_key, now).await;
    match health.prekeys {
        PrekeyHealth::Unknown { reason } => AutoRefreshResult::Failed {
            reason: format!("could not check the prekeys: {reason}"),
        },
        PrekeyHealth::Checked { expiries } if !needs_refresh(&expiries, now) => {
            AutoRefreshResult::Fresh
        }
        PrekeyHealth::Checked { .. } => match client.refresh_prekeys(AUTO_REFRESH_COUNT, 0).await {
            Ok(published) => AutoRefreshResult::Refreshed { published },
            Err(ClientError::Net(
                NetError::UpdateUnauthorized { .. } | NetError::NotInUseHere { .. },
            )) => AutoRefreshResult::NotInUse,
            Err(e) => AutoRefreshResult::Failed {
                reason: CommandError::from(e).message,
            },
        },
    }
}

/// Refresh the active identity's prekeys if they are few or running out.
#[tauri::command]
pub async fn maybe_refresh_prekeys(state: State<'_, AppState>) -> CommandResult<AutoRefreshResult> {
    // Copy what is needed and drop the guard before the network calls.
    let (client, reader, username, name, domain, key_hex, in_use) = {
        let guard = state.active.read().await;
        let Some(active) = guard.as_ref() else {
            return Ok(AutoRefreshResult::Skipped);
        };
        if !active.publish_configured {
            return Ok(AutoRefreshResult::Skipped);
        }
        (
            Arc::clone(&active.client),
            Arc::clone(&active.refreshable_reader),
            active.username.clone(),
            active.name.clone(),
            active.domain.clone(),
            active.client.ed25519_signing_public_key_hex(),
            Arc::clone(&active.in_use),
        )
    };
    if !in_use.load(Ordering::SeqCst) {
        persist_not_in_use(&state, &username);
        return Ok(AutoRefreshResult::NotInUse);
    }
    let signing_key: [u8; 32] = hex::decode(&key_hex)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| CommandError::new("internal", "signing key is not 32 bytes"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let outcome = refresh_if_due(&client, reader.as_ref(), &name, &domain, &signing_key, now).await;
    if outcome == AutoRefreshResult::NotInUse {
        persist_not_in_use(&state, &username);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    use async_trait::async_trait;
    use dnsmesh_client::DmpClientConfig;
    use dnsmesh_core::prekeys::{Prekey, prekey_rrset_name};
    use dnsmesh_net::{DnsRecordWriter, GatedWriter, InMemoryDnsStore};

    const USER: &str = "alice";
    const ZONE: &str = "mesh.example";
    const DAY: u64 = 86_400;

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// Alice on `store`, writing through a gate that is open when `in_use`.
    async fn alice(store: &Arc<InMemoryDnsStore>, in_use: bool) -> DmpClient {
        let gate = Arc::new(AtomicBool::new(in_use));
        let writer: Arc<dyn DnsRecordWriter> = Arc::new(GatedWriter::new(store.clone(), gate));
        let client = DmpClient::new(DmpClientConfig {
            username: USER.into(),
            passphrase: "passphrase-for-alice".into(),
            domain: ZONE.into(),
            kdf_salt: Some(b"alice-salt-0123456789".to_vec()),
            db_path: None,
            writer,
            reader: store.clone(),
            rotation_chain_enabled: false,
        })
        .await
        .unwrap();
        if in_use {
            client.publish_identity(true).await.unwrap();
        }
        client
    }

    fn key(client: &DmpClient) -> [u8; 32] {
        hex::decode(client.ed25519_signing_public_key_hex())
            .unwrap()
            .try_into()
            .unwrap()
    }

    async fn advertised(store: &InMemoryDnsStore, client: &DmpClient) -> Vec<u64> {
        let name = prekey_rrset_name(USER, ZONE);
        let txts = store
            .query_txt_record(&name)
            .await
            .unwrap()
            .unwrap_or_default();
        txts.iter()
            .filter_map(|t| Prekey::parse_and_verify(t, &key(client)))
            .map(|p| p.exp)
            .collect()
    }

    async fn advertised_ids(store: &InMemoryDnsStore, client: &DmpClient) -> Vec<u32> {
        let name = prekey_rrset_name(USER, ZONE);
        let txts = store
            .query_txt_record(&name)
            .await
            .unwrap()
            .unwrap_or_default();
        let mut ids: Vec<u32> = txts
            .iter()
            .filter_map(|t| Prekey::parse_and_verify(t, &key(client)))
            .map(|p| p.prekey_id)
            .collect();
        ids.sort_unstable();
        ids
    }

    async fn run(client: &DmpClient, reader: &dyn DnsRecordReader, at: u64) -> AutoRefreshResult {
        refresh_if_due(client, reader, USER, ZONE, &key(client), at).await
    }

    #[test]
    fn a_full_pool_far_from_expiry_is_left_alone() {
        let now = 1_000_000;
        assert!(!needs_refresh(&[now + 7 * DAY; 50], now));
    }

    #[test]
    fn few_or_ending_or_expired_prekeys_are_refreshed() {
        let now = 1_000_000;
        assert!(needs_refresh(&[], now));
        assert!(needs_refresh(&[now + 7 * DAY; 9], now));
        assert!(needs_refresh(&[now + DAY; 50], now));
        // Expired ones do not count as live.
        assert!(needs_refresh(&[now - 1; 50], now));
    }

    /// The bug in #91: a new identity had no prekeys until somebody pressed
    /// a button.
    #[tokio::test]
    async fn a_new_identity_gets_prekeys_without_a_button() {
        let store = Arc::new(InMemoryDnsStore::new());
        let client = alice(&store, true).await;
        assert_eq!(advertised(&store, &client).await, Vec::<u64>::new());

        let outcome = run(&client, store.as_ref(), now()).await;

        assert_eq!(outcome, AutoRefreshResult::Refreshed { published: 50 });
        let exps = advertised(&store, &client).await;
        assert_eq!(exps.len(), 50);
        // They last a week, so a few days away from the app is fine.
        assert!(exps.iter().all(|&e| e > now() + 6 * DAY));
    }

    #[tokio::test]
    async fn a_fresh_pool_is_not_rewritten() {
        let store = Arc::new(InMemoryDnsStore::new());
        let client = alice(&store, true).await;
        run(&client, store.as_ref(), now()).await;
        let before = advertised(&store, &client).await;

        let outcome = run(&client, store.as_ref(), now()).await;

        assert_eq!(outcome, AutoRefreshResult::Fresh);
        assert_eq!(advertised(&store, &client).await, before);
    }

    /// Still holding prekeys from the first batch when they are about to
    /// run out, the app refreshes before the last one goes.
    #[tokio::test]
    async fn a_pool_running_out_is_refreshed_in_time() {
        let store = Arc::new(InMemoryDnsStore::new());
        let client = alice(&store, true).await;
        run(&client, store.as_ref(), now()).await;
        let first = advertised_ids(&store, &client).await;
        assert_eq!(first.len(), 50);
        let six_days_on = now() + 6 * DAY;

        let outcome = run(&client, store.as_ref(), six_days_on).await;

        assert!(
            matches!(outcome, AutoRefreshResult::Refreshed { .. }),
            "{outcome:?}"
        );
        // New prekeys are in DNS, not just a result saying so.
        let now_held = advertised_ids(&store, &client).await;
        assert!(
            now_held.iter().any(|id| !first.contains(id)),
            "{now_held:?}"
        );
    }

    #[tokio::test]
    async fn a_computer_not_in_use_writes_nothing() {
        let store = Arc::new(InMemoryDnsStore::new());
        let in_use = alice(&store, true).await;
        let copy = alice(&store, false).await;

        let outcome = run(&copy, store.as_ref(), now()).await;

        assert_eq!(outcome, AutoRefreshResult::NotInUse);
        assert_eq!(advertised(&store, &in_use).await, Vec::<u64>::new());
    }

    /// Answers every write the way a router that answers DNS itself does:
    /// with no signature.
    struct Middlebox;

    #[async_trait]
    impl DnsRecordWriter for Middlebox {
        async fn publish_txt_record(&self, name: &str, _: &str, _: u32) -> Result<bool, NetError> {
            Err(NetError::UpdateUnsigned {
                name: name.into(),
                server: "192.0.2.1:53".into(),
                detail: "UDP: missing tsig; TCP: missing tsig".into(),
            })
        }
        async fn delete_txt_record(&self, name: &str, _: Option<&str>) -> Result<bool, NetError> {
            self.publish_txt_record(name, "", 0).await
        }
    }

    /// An unsigned answer is a network problem: the refresh fails with a
    /// reason that says what to try, and this computer stays the one in use.
    #[tokio::test]
    async fn an_unsigned_answer_fails_without_giving_up_the_account() {
        let store = Arc::new(InMemoryDnsStore::new());
        // Alice's identity is already in DNS; only the writes from here on
        // meet the middlebox.
        alice(&store, true).await;
        let gate = Arc::new(AtomicBool::new(true));
        let writer: Arc<dyn DnsRecordWriter> =
            Arc::new(GatedWriter::new(Arc::new(Middlebox), Arc::clone(&gate)));
        let client = DmpClient::new(DmpClientConfig {
            username: USER.into(),
            passphrase: "passphrase-for-alice".into(),
            domain: ZONE.into(),
            kdf_salt: Some(b"alice-salt-0123456789".to_vec()),
            db_path: None,
            writer,
            reader: store.clone(),
            rotation_chain_enabled: false,
        })
        .await
        .unwrap();

        match run(&client, store.as_ref(), now()).await {
            AutoRefreshResult::Failed { reason } => assert!(reason.contains("VPN"), "{reason}"),
            other => panic!("expected Failed, got {other:?}"),
        }
        assert!(gate.load(std::sync::atomic::Ordering::SeqCst));
    }

    struct Unreachable;

    #[async_trait]
    impl DnsRecordReader for Unreachable {
        async fn query_txt_record(&self, _: &str) -> Result<Option<Vec<String>>, NetError> {
            Err(NetError::Transport("no route to the node".into()))
        }
    }

    /// Could not look is not "has none": nothing is written on a guess.
    #[tokio::test]
    async fn a_failed_check_writes_nothing() {
        let store = Arc::new(InMemoryDnsStore::new());
        let client = alice(&store, true).await;

        let outcome = run(&client, &Unreachable, now()).await;

        assert!(
            matches!(outcome, AutoRefreshResult::Failed { .. }),
            "{outcome:?}"
        );
        assert_eq!(advertised(&store, &client).await, Vec::<u64>::new());
    }
}
