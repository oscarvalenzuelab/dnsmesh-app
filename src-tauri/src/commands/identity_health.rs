//! What other people see in DNS for the active identity: whether its
//! signed record is there and when each of its prekeys expires. The
//! frontend turns this into warnings (`src/lib/identityHealth.ts`).

use std::sync::Arc;

use serde::Serialize;
use tauri::State;

use dnsmesh_client::publish::DEFAULT_IDENTITY_TTL_SECONDS;
use dnsmesh_core::heartbeat::HeartbeatRecord;
use dnsmesh_core::identity::{IdentityRecord, identity_domain};
use dnsmesh_core::prekeys::{Prekey, prekey_rrset_name};
use dnsmesh_net::DnsRecordReader;

use crate::error::{CommandError, CommandResult};
use crate::state::AppState;

/// The resolver pool returns the same empty answer for a name that is absent
/// and for a query nobody answered (dnsmesh-net `query_txt_record`). So an
/// empty identity name proves nothing unless the node serving the zone is
/// shown to be up now. A node that heartbeats publishes a signed record at
/// `_dnsmesh-heartbeat.<zone>`; heartbeats are opt-in, so its absence proves
/// nothing. Our own prekeys are not evidence: a cache can serve them for up
/// to 24 hours after the node goes down.
const HEARTBEAT_PREFIX: &str = "_dnsmesh-heartbeat.";

/// A heartbeat counts only if its signature verifies and its signed
/// timestamp is within this many seconds of now: three times the node's
/// default refresh interval of 300 seconds (dmp/server/heartbeat_worker.py).
const HEARTBEAT_FRESH_SECONDS: u64 = 3 * 300;

fn fresh_heartbeat(records: &[String], now: u64) -> bool {
    records.iter().any(|wire| {
        HeartbeatRecord::parse_and_verify(wire, Some(now), HEARTBEAT_FRESH_SECONDS).is_some()
    })
}

fn heartbeat_name(domain: &str) -> String {
    format!("{HEARTBEAT_PREFIX}{}", domain.trim_end_matches('.'))
}

const NO_ANSWER: &str = "nothing in this zone answered";

/// State of the identity record. `NotPublished` is definite: something else
/// in the zone answered. `NotFound` means nothing came back and nothing
/// showed the zone was reachable, so it may be unpublished or unreachable.
/// `Unknown` means the lookup failed outright.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RecordHealth {
    /// `published_at` is the signed timestamp of the newest record.
    Published {
        published_at: u64,
    },
    NotPublished,
    NotFound,
    Unknown {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PrekeyHealth {
    /// Signed expiry (unix seconds) of every prekey in DNS that this
    /// identity signed, expired ones included, ascending.
    Checked {
        expiries: Vec<u64>,
    },
    Unknown {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IdentityHealth {
    pub record: RecordHealth,
    pub prekeys: PrekeyHealth,
    /// How long a published identity record lives.
    pub record_ttl_seconds: u64,
}

/// Newest timestamp among records at our name that carry our username
/// and our signing key. A record signed by anyone else is not ours.
fn newest_own_record(records: &[String], username: &str, signing_key: &[u8; 32]) -> Option<u64> {
    records
        .iter()
        .filter_map(|txt| IdentityRecord::parse_and_verify(txt))
        .filter(|(rec, _)| rec.username == username && rec.ed25519_spk == *signing_key)
        .map(|(rec, _)| rec.ts)
        .max()
}

fn own_prekey_expiries(records: &[String], signing_key: &[u8; 32]) -> Vec<u64> {
    let mut out: Vec<u64> = records
        .iter()
        .filter_map(|txt| Prekey::parse_and_verify(txt, signing_key))
        .map(|pk| pk.exp)
        .collect();
    out.sort_unstable();
    out
}

pub(crate) async fn check_identity_health(
    reader: &dyn DnsRecordReader,
    username: &str,
    domain: &str,
    signing_key: &[u8; 32],
    now: u64,
) -> IdentityHealth {
    let record_name = identity_domain(username, domain);
    let prekey_name = prekey_rrset_name(username, domain);
    let (record_txt, prekey_txt) = tokio::join!(
        reader.query_txt_record(&record_name),
        reader.query_txt_record(&prekey_name),
    );
    // An empty answer is believed only if the zone is shown to be answering:
    // our identity record came back, or the node's heartbeat is fresh. Only
    // pay for the heartbeat lookup when it decides something.
    let record_answered = matches!(record_txt, Ok(Some(_)));
    let answered = record_answered
        || ((matches!(record_txt, Ok(None)) || matches!(prekey_txt, Ok(None)))
            && match reader.query_txt_record(&heartbeat_name(domain)).await {
                Ok(Some(wires)) => fresh_heartbeat(&wires, now),
                _ => false,
            });
    let no_answer = || NO_ANSWER.to_string();

    let record = match record_txt {
        Err(e) => RecordHealth::Unknown {
            reason: e.to_string(),
        },
        Ok(None) if !answered => RecordHealth::NotFound,
        Ok(None) => RecordHealth::NotPublished,
        Ok(Some(txts)) => newest_own_record(&txts, username, signing_key)
            .map_or(RecordHealth::NotPublished, |published_at| {
                RecordHealth::Published { published_at }
            }),
    };
    let prekeys = match prekey_txt {
        Err(e) => PrekeyHealth::Unknown {
            reason: e.to_string(),
        },
        Ok(None) if !answered => PrekeyHealth::Unknown {
            reason: no_answer(),
        },
        Ok(None) => PrekeyHealth::Checked { expiries: vec![] },
        Ok(Some(txts)) => PrekeyHealth::Checked {
            expiries: own_prekey_expiries(&txts, signing_key),
        },
    };
    IdentityHealth {
        record,
        prekeys,
        record_ttl_seconds: u64::from(DEFAULT_IDENTITY_TTL_SECONDS),
    }
}

/// Look up the active identity's record and prekeys the way a sender would.
/// Never fails on a network problem: that comes back as `Unknown`.
#[tauri::command]
pub async fn identity_health(state: State<'_, AppState>) -> CommandResult<IdentityHealth> {
    // Drop the guard before the network calls so lock/switch don't wait on them.
    let (reader, username, domain, key_hex) = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        (
            Arc::clone(&active.refreshable_reader),
            active.username.clone(),
            active.domain.clone(),
            active.client.ed25519_signing_public_key_hex(),
        )
    };
    let signing_key: [u8; 32] = hex::decode(&key_hex)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| CommandError::new("internal", "signing key is not 32 bytes"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    Ok(check_identity_health(reader.as_ref(), &username, &domain, &signing_key, now).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use dnsmesh_core::crypto::DmpCrypto;
    use dnsmesh_core::identity::make_record;
    use dnsmesh_net::{DnsRecordWriter, InMemoryDnsStore, NetError};

    const USER: &str = "alice";
    const ZONE: &str = "mesh.example";

    async fn put(store: &InMemoryDnsStore, name: &str, value: &str) {
        assert!(store.publish_txt_record(name, value, 60).await.unwrap());
    }

    fn signed_record(crypto: &DmpCrypto, username: &str, ts: u64) -> String {
        make_record(crypto, username, Some(ts), &[1, 2])
            .unwrap()
            .sign(crypto)
            .unwrap()
    }

    fn signed_prekey(crypto: &DmpCrypto, id: u8, exp: u64) -> String {
        Prekey {
            prekey_id: u32::from(id),
            public_key: [id; 32],
            exp,
        }
        .sign(crypto)
        .unwrap()
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// A heartbeat for ZONE signed by a node operator, with timestamp `ts`.
    fn signed_heartbeat(ts: u64) -> String {
        let operator = DmpCrypto::generate();
        HeartbeatRecord {
            endpoint: "https://node.example.com".into(),
            operator_spk: operator.signing_public_key_bytes(),
            version: "test".into(),
            ts,
            exp: ts + 86_400,
            capabilities: 0,
            claim_provider_zone: String::new(),
        }
        .sign(&operator)
        .unwrap()
    }

    async fn check(store: &InMemoryDnsStore, me: &DmpCrypto) -> IdentityHealth {
        check_identity_health(store, USER, ZONE, &me.signing_public_key_bytes(), now()).await
    }

    #[tokio::test]
    async fn reports_newest_own_record_and_only_own_prekeys() {
        let me = DmpCrypto::generate();
        let other = DmpCrypto::generate();
        let store = InMemoryDnsStore::new();
        let id_name = identity_domain(USER, ZONE);
        put(&store, &id_name, &signed_record(&me, USER, 100)).await;
        put(&store, &id_name, &signed_record(&me, USER, 300)).await;
        // Newer, but signed by somebody else: not ours.
        put(&store, &id_name, &signed_record(&other, USER, 900)).await;
        let pk_name = prekey_rrset_name(USER, ZONE);
        put(&store, &pk_name, &signed_prekey(&me, 1, 5_000)).await;
        put(&store, &pk_name, &signed_prekey(&me, 2, 1_000)).await;
        put(&store, &pk_name, &signed_prekey(&other, 3, 9_000)).await;
        put(&store, &pk_name, "v=dmp1;t=prekey;d=garbage").await;

        let health = check(&store, &me).await;
        assert_eq!(health.record, RecordHealth::Published { published_at: 300 });
        assert_eq!(
            health.prekeys,
            PrekeyHealth::Checked {
                expiries: vec![1_000, 5_000]
            }
        );
        assert_eq!(health.record_ttl_seconds, 86_400);
    }

    /// Resolvers pointed only at the user's own node: it answers for its
    /// own zone, so an absent identity there is definitely unpublished.
    #[tokio::test]
    async fn absent_identity_with_a_fresh_signed_heartbeat_is_not_published() {
        let me = DmpCrypto::generate();
        let store = InMemoryDnsStore::new();
        put(&store, &heartbeat_name(ZONE), &signed_heartbeat(now() - 60)).await;
        let health = check(&store, &me).await;
        assert_eq!(health.record, RecordHealth::NotPublished);
        assert_eq!(health.prekeys, PrekeyHealth::Checked { expiries: vec![] });
    }

    /// A cache can keep serving a heartbeat after the node is gone; one
    /// signed longer ago than the freshness bound proves nothing.
    #[tokio::test]
    async fn a_stale_heartbeat_leaves_an_absent_identity_hedged() {
        let me = DmpCrypto::generate();
        let store = InMemoryDnsStore::new();
        let stale = now() - HEARTBEAT_FRESH_SECONDS - 60;
        put(&store, &heartbeat_name(ZONE), &signed_heartbeat(stale)).await;
        let health = check(&store, &me).await;
        assert_eq!(health.record, RecordHealth::NotFound);
    }

    #[tokio::test]
    async fn an_unsigned_heartbeat_leaves_an_absent_identity_hedged() {
        let me = DmpCrypto::generate();
        let store = InMemoryDnsStore::new();
        put(&store, &heartbeat_name(ZONE), "v=dmp1;t=heartbeat;d=x").await;
        let health = check(&store, &me).await;
        assert_eq!(health.record, RecordHealth::NotFound);
    }

    /// The user's own node is down: public resolvers fail on every name in
    /// its zone but still answer names elsewhere. That must not read as
    /// "not published".
    #[tokio::test]
    async fn names_outside_the_zone_answering_prove_nothing() {
        let me = DmpCrypto::generate();
        let store = InMemoryDnsStore::new();
        put(&store, "google.com", "v=spf1 -all").await;
        put(
            &store,
            "_dnsmesh-heartbeat.other.example",
            "v=dmp1;t=heartbeat;d=x",
        )
        .await;
        let health = check(&store, &me).await;
        assert_eq!(health.record, RecordHealth::NotFound);
        assert_eq!(
            health.prekeys,
            PrekeyHealth::Unknown {
                reason: NO_ANSWER.into()
            }
        );
    }

    /// Our own prekeys can come from a cache while the node is down, so
    /// they do not make an absent identity definite.
    #[tokio::test]
    async fn absent_identity_beside_our_prekeys_is_still_hedged() {
        let me = DmpCrypto::generate();
        let store = InMemoryDnsStore::new();
        put(
            &store,
            &prekey_rrset_name(USER, ZONE),
            &signed_prekey(&me, 1, 10),
        )
        .await;
        let health = check(&store, &me).await;
        assert_eq!(health.record, RecordHealth::NotFound);
        assert_eq!(health.prekeys, PrekeyHealth::Checked { expiries: vec![10] });
    }

    #[tokio::test]
    async fn a_record_signed_by_another_key_is_not_ours() {
        let me = DmpCrypto::generate();
        let other = DmpCrypto::generate();
        let store = InMemoryDnsStore::new();
        put(
            &store,
            &identity_domain(USER, ZONE),
            &signed_record(&other, USER, 50),
        )
        .await;
        put(
            &store,
            &prekey_rrset_name(USER, ZONE),
            &signed_prekey(&me, 1, 10),
        )
        .await;
        let health = check(&store, &me).await;
        assert_eq!(health.record, RecordHealth::NotPublished);
    }

    struct FailingReader;

    #[async_trait]
    impl DnsRecordReader for FailingReader {
        async fn query_txt_record(&self, _name: &str) -> Result<Option<Vec<String>>, NetError> {
            Err(NetError::InvalidConfig("resolver down".into()))
        }
    }

    #[tokio::test]
    async fn a_failed_lookup_is_unknown_with_its_reason() {
        let me = DmpCrypto::generate();
        let health = check_identity_health(
            &FailingReader,
            USER,
            ZONE,
            &me.signing_public_key_bytes(),
            now(),
        )
        .await;
        let reason = NetError::InvalidConfig("resolver down".into()).to_string();
        assert_eq!(
            health.record,
            RecordHealth::Unknown {
                reason: reason.clone()
            }
        );
        assert_eq!(health.prekeys, PrekeyHealth::Unknown { reason });
    }

    /// Locks the wire shape `src/lib/api.ts` reads.
    #[test]
    fn identity_health_serializes_with_status_tags() {
        let health = IdentityHealth {
            record: RecordHealth::Published { published_at: 7 },
            prekeys: PrekeyHealth::Checked { expiries: vec![9] },
            record_ttl_seconds: 86_400,
        };
        assert_eq!(
            serde_json::to_string(&health).unwrap(),
            "{\"record\":{\"status\":\"published\",\"published_at\":7},\
             \"prekeys\":{\"status\":\"checked\",\"expiries\":[9]},\
             \"record_ttl_seconds\":86400}"
        );
        assert_eq!(
            serde_json::to_string(&RecordHealth::NotPublished).unwrap(),
            "{\"status\":\"not_published\"}"
        );
        assert_eq!(
            serde_json::to_string(&RecordHealth::NotFound).unwrap(),
            "{\"status\":\"not_found\"}"
        );
        assert_eq!(
            serde_json::to_string(&PrekeyHealth::Unknown { reason: "x".into() }).unwrap(),
            "{\"status\":\"unknown\",\"reason\":\"x\"}"
        );
    }
}
