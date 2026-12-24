//! Send + receive commands. `receive_messages` is pull-only; the UI
//! drives polls via the Refresh button or a `setInterval`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::State;

use dnsmesh_client::addressing::{SLOT_COUNT, slot_domain};
use dnsmesh_client::{ClientError, DmpClient, InboxMessage, Received, SendOptions};
use dnsmesh_core::manifest::SlotManifest;

use crate::commands::inbox::{PersistedGroup, append_for_username};
use crate::commands::intro::persisted_from;
use crate::error::{CommandError, CommandResult};
use crate::state::{AppState, build_reader};

/// Build the provider-zone list passed to the SDK's
/// `send`. Always includes the sender's own zone so
/// a receiver walking us via their `claim_via` configuration discovers
/// the message; preserves whatever the user configured beyond that.
/// Deduped — an already-configured own-zone is not added twice.
///
/// The manifest + chunks `send_message` writes always land in
/// `self.domain` (the sender's zone), not the recipient's. Without an
/// own-zone claim record a receiver walking us via `receive_via_claim`
/// has no concrete record to find — cross-zone first-contact silently
/// fails. Adding the own-zone claim unconditionally closes that loop.
pub(crate) fn build_send_provider_list(configured: &[String], own_zone: &str) -> Vec<String> {
    let mut out: Vec<String> = configured.to_vec();
    if !out.iter().any(|z| z == own_zone) {
        out.push(own_zone.to_string());
    }
    out
}

/// Args for [`send_message`].
#[derive(Debug, Clone, Deserialize)]
pub struct SendMessageArgs {
    /// Identity the user wrote this as. A switch can be under way when the
    /// message arrives here, and it must not go out as somebody else.
    pub identity: String,
    /// `user@host` of a pinned contact.
    pub recipient: String,
    /// UTF-8 plaintext.
    pub plaintext: String,
    /// How long the message waits for the recipient. The SDK refuses a
    /// value outside the range it supports.
    pub ttl_seconds: u64,
    /// Send even if the recipient has no fresh prekeys, to their long-term
    /// key, without forward secrecy. Set only after the user said so.
    #[serde(default)]
    pub allow_long_term_key: bool,
}

/// Result of [`send_message`] — the 16-byte message ID, hex-encoded for JS.
#[derive(Debug, Clone, Serialize)]
pub struct SendMessageResult {
    pub msg_id_hex: String,
    /// Set only when the sender's **own** zone claim failed, which can
    /// leave the message undiscoverable entirely. Worth interrupting for.
    #[serde(default)]
    pub undiscoverable_via: Vec<String>,
    /// Other federation zones the claim could not reach, because this
    /// identity holds no publish credentials for them.
    ///
    /// Expected for anyone registered with a single node, so the composer
    /// does not alarm on it. Exposed so Settings can explain it once
    /// instead of per message.
    #[serde(default)]
    pub unreachable_zones: Vec<String>,
    /// False when the message went to the recipient's long-term key, so it
    /// has no forward secrecy.
    pub forward_secret: bool,
}

#[tauri::command]
pub async fn send_message(
    args: SendMessageArgs,
    state: State<'_, AppState>,
) -> CommandResult<SendMessageResult> {
    // Copy what the send needs and release the lock before touching the
    // network. Holding it across a slow publish made lock and identity
    // switch wait for the whole send.
    let (client, domain, claim_via) = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        if active.username != args.identity {
            return Err(CommandError::new(
                "identity_changed",
                "another identity is active now, so the message was not sent",
            ));
        }
        if !active.publish_configured {
            return Err(CommandError::new(
                "publish_unconfigured",
                "send requires a configured publish (TSIG) destination — open Settings to add one",
            ));
        }
        (
            Arc::clone(&active.client),
            active.domain.clone(),
            active.claim_via.clone(),
        )
    };
    if args.recipient.trim().is_empty() {
        return Err(CommandError::new(
            "validation",
            "recipient must not be empty",
        ));
    }
    // Always publish a claim — see `build_send_provider_list` for the
    // own-zone-always rationale.
    // Same-zone sends pay a redundant own-zone claim that the
    // receiver's replay cache dedupes; cheaper than branching.
    let provider_zones = build_send_provider_list(&claim_via, &domain);
    let providers: Vec<&str> = provider_zones.iter().map(String::as_str).collect();
    let options = SendOptions {
        ttl_seconds: args.ttl_seconds,
        claim_via: &providers,
        allow_long_term_key: args.allow_long_term_key,
    };
    let sent = client
        .send(args.recipient.trim(), args.plaintext.as_bytes(), &options)
        .await?;

    // Split the failures by whether the user can act on them.
    //
    // Every identity is seeded with the other federation zones in
    // `claim_via`, and publishing into one needs credentials for that
    // zone's node. Registered with a single node — the normal case — those
    // attempts always fail. Surfacing them per send means a warning on
    // literally every message, which trains the user to ignore it and
    // buries the case that does matter.
    //
    // The own-zone claim is different. Without it, a recipient walking us
    // via `receive_via_claim` has nothing to find, so the message may not
    // be discoverable at all. That is worth interrupting for.
    let own_zone_failed = sent
        .claim_failures
        .iter()
        .any(|f| f.provider_zone == domain);
    let opportunistic: Vec<String> = sent
        .claim_failures
        .iter()
        .filter(|f| f.provider_zone != domain)
        .map(|f| f.provider_zone.clone())
        .collect();

    if own_zone_failed {
        tracing::warn!(
            zone = domain.as_str(),
            "own-zone claim failed; this message may not be discoverable",
        );
    }
    if !opportunistic.is_empty() {
        // Logged, not surfaced: expected whenever the user is registered
        // with fewer nodes than they have claim-via zones configured.
        tracing::info!(
            zones = ?opportunistic,
            "claim records skipped for zones we hold no credentials for",
        );
    }

    Ok(SendMessageResult {
        msg_id_hex: hex::encode(sent.msg_id),
        undiscoverable_via: if own_zone_failed {
            vec![domain.clone()]
        } else {
            Vec::new()
        },
        unreachable_zones: opportunistic,
        forward_secret: sent.forward_secret,
    })
}

/// One decrypted inbox row. Plaintext is surfaced as both lossy UTF-8
/// (for display) and raw bytes (so binary payloads round-trip without
/// information loss). `sender_signing_pk_hex` is the lookup key
/// against the pinned contact list. `sender_label`, when present, is
/// the SPK-verified `user@host` claim lifted from the inbound DMPv2
/// envelope — the UI renders it instead of (or alongside) the SPK
/// hex so first-contact messages show a human-readable name.
#[derive(Debug, Clone, Serialize)]
pub struct InboxMessageView {
    pub sender_signing_pk_hex: String,
    pub msg_id_hex: String,
    pub timestamp: u64,
    pub plaintext_utf8: String,
    pub plaintext_bytes: Vec<u8>,
    pub sender_label: Option<String>,
    /// Set when this was written to a group.
    pub group: Option<PersistedGroup>,
}

impl From<InboxMessage> for InboxMessageView {
    fn from(m: InboxMessage) -> Self {
        let plaintext_utf8 = String::from_utf8_lossy(&m.plaintext).into_owned();
        Self {
            sender_signing_pk_hex: hex::encode(m.sender_signing_pk),
            msg_id_hex: hex::encode(m.msg_id),
            timestamp: m.timestamp,
            plaintext_utf8,
            plaintext_bytes: m.plaintext,
            sender_label: m.sender_label,
            group: m.group.as_ref().map(PersistedGroup::from),
        }
    }
}

/// What one message check picked up.
#[derive(Debug, Clone, Serialize)]
pub struct ReceiveMessagesResult {
    pub messages: Vec<InboxMessageView>,
    /// Set when some of `messages` could not be written to the inbox. They
    /// will not be delivered again, so the UI shows them and this warning.
    pub save_error: Option<String>,
    /// Set when the check could not look at some messages. They were left
    /// unread and the next check tries them again.
    pub check_error: Option<String>,
}

/// What the walks of one check returned, and the first reason one of them
/// could not look at some messages.
#[derive(Default)]
struct Checked {
    messages: Vec<InboxMessage>,
    first_failure: Option<String>,
}

impl Checked {
    fn add(&mut self, received: Received) {
        if let Some(e) = &received.error {
            self.note(e);
        }
        self.messages.extend(received.messages);
    }

    fn note(&mut self, error: &ClientError) {
        self.first_failure.get_or_insert_with(|| error.to_string());
    }

    fn warning(&self) -> Option<String> {
        self.first_failure.as_ref().map(|reason| {
            format!("Some messages could not be checked: {reason}. They will be tried again.")
        })
    }

    fn into_result(self, save_error: Option<String>) -> ReceiveMessagesResult {
        ReceiveMessagesResult {
            check_error: self.warning(),
            messages: self
                .messages
                .into_iter()
                .map(InboxMessageView::from)
                .collect(),
            save_error,
        }
    }
}

/// Write freshly received messages to `username`'s inbox file.
async fn save_received(
    state: &AppState,
    client: &DmpClient,
    username: &str,
    messages: &[InboxMessage],
) -> CommandResult<()> {
    if messages.is_empty() {
        return Ok(());
    }
    append_for_username(
        state,
        username,
        client.storage_key().as_ref(),
        messages.iter().map(persisted_from).collect(),
    )
    .await?;
    Ok(())
}

/// Pull every reassembled message out of the mailbox slots. Each call
/// drains everything visible and flips the replay cache, so a second
/// call returns only what arrived between polls.
///
/// When the active identity has configured claim-via provider zones,
/// we also walk each of them via `receive_via_claim` so cross-zone
/// first-contact messages (which land at the provider zone instead
/// of our authoritative zone) show up in the same call. Per-provider
/// failures are logged via `tracing` and don't abort the merge — a
/// single provider being down should never block delivery from our
/// own zone. Such a failure, and messages a walk could not look at, are
/// returned in `check_error` so the inbox can say they will be tried again.
///
/// Messages are written to the inbox of the identity the check started
/// with, before this returns. The SDK never delivers a message twice, so
/// leaving the save to the caller lost whatever a check had picked up when
/// the user locked or switched identity before it finished.
#[tauri::command]
pub async fn receive_messages(state: State<'_, AppState>) -> CommandResult<ReceiveMessagesResult> {
    // A full walk can take many seconds. Holding the read lock for all of
    // it made lock, unlock and identity switch queue behind the poll, and
    // tokio's fair RwLock then held every later reader behind that writer.
    let (client, username, claim_via) = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        (
            Arc::clone(&active.client),
            active.username.clone(),
            active.claim_via.clone(),
        )
    };
    let mut check = Checked::default();
    let first = client.receive_messages_reporting().await?;
    let mut saved = save_received(&state, &client, &username, &first.messages).await;
    check.add(first);
    for provider in &claim_via {
        // Don't pull more messages that can't be stored. Left alone, they
        // are still there for a later check.
        if saved.is_err() {
            break;
        }
        match client.receive_via_claim_reporting(provider).await {
            Ok(more) => {
                saved = save_received(&state, &client, &username, &more.messages).await;
                check.add(more);
            }
            Err(e) => {
                tracing::warn!(
                    provider = provider.as_str(),
                    error = %e,
                    "claim-via receive failed; skipping this provider for the current poll",
                );
                check.note(&e);
            }
        }
    }
    let save_error = saved.err().map(|e| {
        tracing::error!(error = %e.message, "received messages could not be saved");
        format!(
            "New messages for {username} could not be saved and will be gone once you lock or quit: {}",
            e.message
        )
    });
    Ok(check.into_result(save_error))
}

/// One slot manifest the diagnostic walk found, plus the call's
/// verdict. `decision` mirrors the branches inside
/// `DmpClient::receive_messages`:
///
/// - `signature_invalid` — TXT didn't parse / Ed25519 verify failed.
/// - `recipient_mismatch` — manifest's `recipient_id` is not ours.
/// - `expired` — manifest `exp` has passed.
/// - `deliverable_pinned` — sender SPK is in our pinned set.
/// - `deliverable_tofu` — TOFU mode (no pinned contacts).
/// - `quarantine_intro` — pinned mode, un-pinned sender → intro queue.
///
/// Manifests from every polled zone are reported (not just the
/// freshest) so misdirected publishes are visible.
#[derive(Debug, Clone, Serialize)]
pub struct ManifestSeen {
    pub zone: String,
    pub slot: u32,
    pub sender_spk_hex: String,
    pub msg_id_hex: String,
    pub decision: String,
    pub note: String,
}

/// Diagnostic snapshot returned by [`receive_messages_diagnostic`].
///
/// Walks the same zone/slot space `DmpClient::receive_messages` walks
/// and reports both what was visible and the SDK's delivery verdict
/// per manifest. The real inbox population runs via the SDK call so
/// the diagnostic doesn't double-decrypt or desync the replay cache.
#[derive(Debug, Clone, Serialize)]
pub struct ReceiveDiagnostic {
    /// Identity the diagnostic ran against, in `user@domain` form.
    pub identity: String,
    /// SHA-256 of the X25519 pubkey, hex-encoded.
    pub recipient_id_hex: String,
    /// Zones polled, in walk order. Own zone first, then deduped
    /// pinned-contact zones.
    pub zones_polled: Vec<String>,
    /// `SLOT_COUNT`, exposed so the UI doesn't have to bake it in.
    pub slots_per_zone: u32,
    /// One entry per manifest seen (verified or not).
    pub manifests_found: Vec<ManifestSeen>,
    /// Pinned contact count at diagnostic time. Zero ⇒ TOFU mode.
    pub pinned_contacts: usize,
    /// `true` when the contact set was empty (TOFU mode).
    pub tofu_mode: bool,
    /// Messages the SDK delivered. A nonzero `manifests_found` with
    /// `inbox_count == 0` is the "wrong zone" pattern.
    pub inbox_count: usize,
    /// Free-form notes (transport failures, fallbacks, etc.) rendered
    /// above the manifest table.
    pub notes: Vec<String>,
}

/// Per-zone walker. Factored out so the diagnostic command stays under
/// clippy's `too_many_lines` threshold.
struct DiagnosticWalker<'a> {
    recipient_id: &'a [u8; 32],
    recipient_id_hex: &'a str,
    pinned: &'a HashSet<[u8; 32]>,
    tofu_mode: bool,
    now: u64,
}

impl DiagnosticWalker<'_> {
    /// Poll every slot in `zone` and emit a [`ManifestSeen`] per TXT.
    /// Per-query transport errors are recorded under `notes`.
    async fn walk_zone(
        &self,
        reader: &dyn dnsmesh_net::DnsRecordReader,
        zone: &str,
        manifests_found: &mut Vec<ManifestSeen>,
        notes: &mut Vec<String>,
    ) {
        for slot in 0..SLOT_COUNT {
            let name = slot_domain(self.recipient_id, slot, zone);
            let answers = match reader.query_txt_record(&name).await {
                Ok(Some(records)) => records,
                Ok(None) => continue,
                Err(e) => {
                    notes.push(format!("query {name} failed: {e}"));
                    continue;
                }
            };
            for record in &answers {
                manifests_found.push(self.classify_record(zone, slot, &name, record));
            }
        }
    }

    /// Classify one TXT. Mirrors `DmpClient::receive_messages`'s
    /// branches so the verdict matches what the SDK would do on a
    /// cold replay cache.
    fn classify_record(&self, zone: &str, slot: u32, name: &str, record: &str) -> ManifestSeen {
        let Some((manifest, _sig)) = SlotManifest::parse_and_verify(record) else {
            return ManifestSeen {
                zone: zone.to_string(),
                slot,
                sender_spk_hex: String::new(),
                msg_id_hex: String::new(),
                decision: "signature_invalid".into(),
                note: format!("TXT under {name} did not parse / verify"),
            };
        };
        let sender_hex = hex::encode(manifest.sender_spk);
        let msg_id_hex = hex::encode(manifest.msg_id);
        let (decision, note) = if manifest.recipient_id != *self.recipient_id {
            (
                "recipient_mismatch",
                format!(
                    "manifest names recipient_id {} but ours is {}",
                    hex::encode(manifest.recipient_id),
                    self.recipient_id_hex,
                ),
            )
        } else if manifest.is_expired(Some(self.now)) {
            (
                "expired",
                format!("exp={} (now={})", manifest.exp, self.now),
            )
        } else if self.pinned.contains(&manifest.sender_spk) {
            ("deliverable_pinned", String::new())
        } else if self.tofu_mode {
            (
                "deliverable_tofu",
                "no pinned contacts; TOFU mode accepts any verified manifest".into(),
            )
        } else {
            (
                "quarantine_intro",
                format!(
                    "sender {} is not in your pinned contacts — would land in the intro queue",
                    &sender_hex[..16.min(sender_hex.len())],
                ),
            )
        };
        ManifestSeen {
            zone: zone.to_string(),
            slot,
            sender_spk_hex: sender_hex,
            msg_id_hex,
            decision: decision.into(),
            note,
        }
    }
}

/// Run a verbose receive walk and report what the SDK would see.
///
/// Iterates the same zone/slot space as `DmpClient::receive_messages`.
/// The replay cache is `pub(crate)` inside the SDK, so
/// `decision = "deliverable_*"` describes a cold-cache outcome and a
/// re-run in the same process will still mark a previously-delivered
/// payload as deliverable. The SDK call is invoked at the end so
/// `inbox_count` reflects what actually landed.
#[tauri::command]
pub async fn receive_messages_diagnostic(
    state: State<'_, AppState>,
) -> CommandResult<ReceiveDiagnostic> {
    let guard = state.active.read().await;
    let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
    let identity = format!("{}@{}", active.username, active.domain);
    let recipient_id = active.client.user_id();
    let recipient_id_hex = hex::encode(recipient_id);

    // The SDK's reader is `pub(crate)`. Build a parallel one using the
    // same resolver-overrides policy.
    let cfg = state
        .load_identity_config(&active.username)
        .map_err(CommandError::from)?;
    let mut notes: Vec<String> = Vec::new();
    let reader = match build_reader(cfg.resolvers.as_deref()) {
        Ok(r) => r,
        Err(e) => {
            notes.push(format!(
                "diagnostic reader build failed: {e:#}; falling back to inbox-only count",
            ));
            // Inbox-only fallback: still useful to surface what the
            // live SDK reader can pull.
            let messages = active.client.receive_messages().await?;
            save_received(&state, &active.client, &active.username, &messages).await?;
            return Ok(ReceiveDiagnostic {
                identity,
                recipient_id_hex,
                zones_polled: vec![active.domain.clone()],
                slots_per_zone: SLOT_COUNT,
                manifests_found: Vec::new(),
                pinned_contacts: 0,
                tofu_mode: true,
                inbox_count: messages.len(),
                notes,
            });
        }
    };

    // Same zone walk `receive_messages` uses: own zone first, then
    // deduped pinned-contact zones.
    let contacts = active.client.list_contacts().await?;
    let pinned: HashSet<[u8; 32]> = contacts.iter().map(|c| c.ed25519_spk).collect();
    let tofu_mode = pinned.is_empty();

    let mut zones: Vec<String> = Vec::new();
    let mut seen_zone: HashSet<String> = HashSet::new();
    zones.push(active.domain.clone());
    seen_zone.insert(active.domain.clone());
    for c in &contacts {
        if c.domain.is_empty() {
            continue;
        }
        if seen_zone.insert(c.domain.clone()) {
            zones.push(c.domain.clone());
        }
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let walker = DiagnosticWalker {
        recipient_id: &recipient_id,
        recipient_id_hex: &recipient_id_hex,
        pinned: &pinned,
        tofu_mode,
        now,
    };
    let mut manifests_found: Vec<ManifestSeen> = Vec::new();
    for zone in &zones {
        walker
            .walk_zone(reader.as_ref(), zone, &mut manifests_found, &mut notes)
            .await;
    }

    // Run the live SDK call so the diagnostic reports the same numbers
    // a regular Refresh would. Replay cache flips after this.
    let messages = active.client.receive_messages().await?;
    save_received(&state, &active.client, &active.username, &messages).await?;
    let inbox_count = messages.len();

    Ok(ReceiveDiagnostic {
        identity,
        recipient_id_hex,
        zones_polled: zones,
        slots_per_zone: SLOT_COUNT,
        manifests_found,
        pinned_contacts: contacts.len(),
        tofu_mode,
        inbox_count,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    mod no_fresh_prekey {
        use std::sync::atomic::AtomicBool;

        use dnsmesh_client::DmpClientConfig;
        use dnsmesh_net::InMemoryDnsStore;
        use tauri::Manager;
        use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

        use crate::state::{ActiveClient, RefreshableReader};

        use super::*;

        const ZONE: &str = "mesh.example";

        async fn person(name: &str, store: &Arc<InMemoryDnsStore>) -> DmpClient {
            let client = DmpClient::new(DmpClientConfig {
                username: name.into(),
                passphrase: format!("passphrase-for-{name}"),
                domain: ZONE.into(),
                kdf_salt: Some(format!("{name}-salt-0123456789").into_bytes()),
                db_path: None,
                writer: store.clone(),
                reader: store.clone(),
                rotation_chain_enabled: false,
            })
            .await
            .unwrap();
            client.publish_identity(true).await.unwrap();
            client
        }

        /// Alice unlocked in the app with bob pinned. Bob has prekeys only
        /// when `bob_has_prekeys`.
        async fn app(bob_has_prekeys: bool) -> (tauri::App<MockRuntime>, DmpClient) {
            let store = Arc::new(InMemoryDnsStore::new());
            let alice = person("alice", &store).await;
            let bob = person("bob", &store).await;
            if bob_has_prekeys {
                bob.refresh_prekeys(4, 0).await.unwrap();
            }
            let contact = alice.fetch_identity("bob@mesh.example").await.unwrap();
            alice.add_contact(contact).await.unwrap();
            let app = mock_builder()
                .manage(AppState::new(tempfile::tempdir().unwrap().keep()))
                .build(mock_context(noop_assets()))
                .unwrap();
            *app.state::<AppState>().active.write().await = Some(ActiveClient {
                client: Arc::new(alice),
                username: "alice".into(),
                name: "alice".into(),
                domain: ZONE.into(),
                publish_configured: true,
                refreshable_reader: Arc::new(RefreshableReader::new(store.clone())),
                claim_via: Vec::new(),
                in_use: Arc::new(AtomicBool::new(true)),
            });
            (app, bob)
        }

        fn to_bob(allow_long_term_key: bool) -> SendMessageArgs {
            SendMessageArgs {
                identity: "alice".into(),
                recipient: "bob@mesh.example".into(),
                plaintext: "hi bob".into(),
                ttl_seconds: 3600,
                allow_long_term_key,
            }
        }

        /// The composer needs the kind and the address to ask "send anyway".
        #[tokio::test]
        async fn a_recipient_without_prekeys_is_asked_about_first() {
            let (app, bob) = app(false).await;

            let err = send_message(to_bob(false), app.state()).await.unwrap_err();

            assert_eq!(err.kind, "no_fresh_prekey");
            assert_eq!(err.details.as_ref().unwrap()["address"], "bob@mesh.example");
            assert_eq!(bob.receive_messages().await.unwrap().len(), 0);
        }

        #[tokio::test]
        async fn send_anyway_arrives_and_is_marked() {
            let (app, bob) = app(false).await;

            let sent = send_message(to_bob(true), app.state()).await.unwrap();

            assert!(!sent.forward_secret);
            assert_eq!(bob.receive_messages().await.unwrap().len(), 1);
        }

        #[tokio::test]
        async fn a_recipient_with_prekeys_is_sent_with_forward_secrecy() {
            let (app, _bob) = app(true).await;

            let sent = send_message(to_bob(false), app.state()).await.unwrap();

            assert!(sent.forward_secret);
        }
    }

    #[test]
    fn inbox_message_view_round_trips_hex() {
        let m = InboxMessage {
            sender_signing_pk: [0xAB; 32],
            plaintext: b"hello".to_vec(),
            timestamp: 1_700_000_000,
            msg_id: [0xCD; 16],
            sender_label: Some("alice@mesh.local".to_string()),
            group: None,
        };
        let view: InboxMessageView = m.into();
        assert_eq!(view.sender_signing_pk_hex, "ab".repeat(32));
        assert_eq!(view.sender_label.as_deref(), Some("alice@mesh.local"));
        assert_eq!(view.msg_id_hex, "cd".repeat(16));
        assert_eq!(view.plaintext_utf8, "hello");
    }

    /// Lock the wire shape consumed by the diagnostic panel.
    #[test]
    fn receive_diagnostic_serializes_with_expected_keys() {
        let diag = ReceiveDiagnostic {
            identity: "alice@mesh.example.com".into(),
            recipient_id_hex: "ab".repeat(32),
            zones_polled: vec!["mesh.example.com".into(), "other.zone".into()],
            slots_per_zone: SLOT_COUNT,
            manifests_found: vec![ManifestSeen {
                zone: "mesh.example.com".into(),
                slot: 3,
                sender_spk_hex: "cd".repeat(32),
                msg_id_hex: "ef".repeat(16),
                decision: "deliverable_pinned".into(),
                note: String::new(),
            }],
            pinned_contacts: 2,
            tofu_mode: false,
            inbox_count: 1,
            notes: vec!["heads up".into()],
        };
        let s = serde_json::to_string(&diag).expect("serialize");
        for needle in [
            "\"identity\":",
            "\"recipient_id_hex\":",
            "\"zones_polled\":",
            "\"slots_per_zone\":10",
            "\"manifests_found\":",
            "\"pinned_contacts\":2",
            "\"tofu_mode\":false",
            "\"inbox_count\":1",
            "\"notes\":",
            "\"zone\":\"mesh.example.com\"",
            "\"slot\":3",
            "\"sender_spk_hex\":",
            "\"msg_id_hex\":",
            "\"decision\":\"deliverable_pinned\"",
        ] {
            assert!(s.contains(needle), "expected {needle:?} in {s}");
        }
    }

    /// Provider list with no user-configured claim_via must still
    /// carry the sender's own zone — the change that makes cross-zone
    /// first-contact work without manual setup.
    #[test]
    fn build_send_provider_list_empty_configured_adds_own_zone() {
        let out = build_send_provider_list(&[], "dmp.dnsmesh.io");
        assert_eq!(out, vec!["dmp.dnsmesh.io".to_string()]);
    }

    /// Own zone already in the configured list — don't double-add.
    /// Same-zone sends with the federation defaults populated could
    /// hit this when the user's zone happens to match a default.
    #[test]
    fn build_send_provider_list_own_zone_already_present_is_no_op() {
        let configured = vec!["dmp.dnsmesh.io".to_string(), "dmp.dnsmesh.de".to_string()];
        let out = build_send_provider_list(&configured, "dmp.dnsmesh.io");
        assert_eq!(out, configured);
    }

    /// Configured zones that don't include the own zone get the own
    /// zone appended; relative ordering of configured zones preserved.
    #[test]
    fn build_send_provider_list_appends_own_zone_when_missing() {
        let configured = vec!["dmp.dnsmesh.de".to_string(), "dmp.dnsmesh.pro".to_string()];
        let out = build_send_provider_list(&configured, "dmp.dnsmesh.io");
        assert_eq!(
            out,
            vec![
                "dmp.dnsmesh.de".to_string(),
                "dmp.dnsmesh.pro".to_string(),
                "dmp.dnsmesh.io".to_string(),
            ],
        );
    }

    fn message(id: u8) -> InboxMessage {
        InboxMessage {
            sender_signing_pk: [1; 32],
            plaintext: vec![id],
            timestamp: 0,
            msg_id: [id; 16],
            sender_label: None,
            group: None,
        }
    }

    fn received(ids: &[u8], error: Option<&str>) -> Received {
        Received {
            messages: ids.iter().copied().map(message).collect(),
            unchecked: usize::from(error.is_some()),
            error: error.map(|e| ClientError::InvalidConfig(e.to_string())),
            // Why a manifest was passed over. Nothing in this file reads it;
            // these fixtures are about what the user is told after a walk.
            dropped: dnsmesh_client::receive::Dropped::default(),
        }
    }

    /// Messages a walk opened are kept when it could not look at others,
    /// and the user is told the first reason.
    #[test]
    fn a_partial_check_keeps_its_messages_and_says_why() {
        let mut check = Checked::default();
        check.add(received(&[1], None));
        assert_eq!(check.warning(), None);
        check.add(received(&[2, 3], Some("first reason")));
        check.add(received(&[4], Some("second reason")));
        let ids: Vec<u8> = check.messages.iter().map(|m| m.plaintext[0]).collect();
        assert_eq!(ids, [1, 2, 3, 4]);
        let warning = check.warning().expect("a warning");
        assert!(
            warning.starts_with("Some messages could not be checked: "),
            "{warning}"
        );
        assert!(warning.contains("first reason"), "{warning}");
        assert!(!warning.contains("second reason"), "{warning}");
        assert!(warning.ends_with("They will be tried again."), "{warning}");
    }

    /// A claim provider that could not be read at all leaves its messages
    /// there for the next check, which is the same thing to the user.
    #[test]
    fn a_provider_that_failed_is_reported_too() {
        let mut check = Checked::default();
        check.add(received(&[1], None));
        check.note(&ClientError::InvalidConfig("provider down".into()));
        assert!(check.warning().unwrap().contains("provider down"));
        assert_eq!(check.messages.len(), 1);
    }

    #[test]
    fn receive_result_carries_the_check_warning() {
        let mut check = Checked::default();
        check.add(received(&[], Some("slow")));
        let result = check.into_result(None);
        let s = serde_json::to_string(&result).unwrap();
        assert!(
            s.contains("\"check_error\":\"Some messages could not be checked"),
            "{s}"
        );
        assert!(s.contains("\"save_error\":null"), "{s}");
        let s = serde_json::to_string(&Checked::default().into_result(None)).unwrap();
        assert!(s.contains("\"check_error\":null"), "{s}");
    }

    /// Decision strings drive the per-manifest status badge in the
    /// Inbox page — the TS switch must stay in sync with this set.
    #[test]
    fn manifest_seen_decisions_have_stable_strings() {
        let cases = [
            "signature_invalid",
            "recipient_mismatch",
            "expired",
            "deliverable_pinned",
            "deliverable_tofu",
            "quarantine_intro",
        ];
        for c in cases {
            let m = ManifestSeen {
                zone: "z".into(),
                slot: 0,
                sender_spk_hex: String::new(),
                msg_id_hex: String::new(),
                decision: c.into(),
                note: String::new(),
            };
            let s = serde_json::to_string(&m).unwrap();
            assert!(s.contains(&format!("\"decision\":\"{c}\"")));
        }
    }
}
