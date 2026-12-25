//! Moving an account between computers: "Use it here" and "Sign out every
//! computer".
//!
//! One account can live on several computers, but only one is in use at a
//! time. The node keeps one working login (TSIG) key per account and a new
//! registration replaces it, so registering from this computer is what
//! makes it the one in use: the other computer's writes start failing and
//! it stops writing (see [`dnsmesh_net::GatedWriter`]).
//!
//! History does not move. Messages already delivered to the other computer
//! stay there; only messages sent from now on reach this one.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::Serialize;
use tauri::State;

use crate::commands::identity::{
    InitOrUnlockArgs, PublishConfigInput, init_or_unlock, materialise_publish_block,
};
use crate::commands::nodes::{RegisteredTsig, mint_tsig};
use crate::error::{CommandError, CommandResult};
use crate::state::AppState;

/// Prekeys published when this computer takes over. Matches the app's own
/// refresh (`IdentityWarnings.svelte`).
pub const TAKE_OVER_PREKEYS: u32 = 50;
/// Their lifetime, in seconds. 0 means the library default, a week, the
/// same as the app's own refresh.
pub const TAKE_OVER_PREKEY_TTL: u64 = 0;

/// Shown when the account has no saved registration endpoint.
pub const NO_ENDPOINT: &str =
    "No registration endpoint is saved for this account. Register it once in Settings.";
/// Shown when the node rate-limits registration.
pub const RATE_LIMITED: &str = "The node is limiting sign-ins. Wait a few minutes and try again.";

/// What "Use it here" did.
#[derive(Debug, Clone, Serialize)]
pub struct TakeOverResult {
    /// Fresh prekeys now published from this computer.
    pub prekeys_published: u32,
    /// Prekeys already on this computer (copied in by an import, or made
    /// before) that still open old messages but are never published again.
    pub prekeys_retired: u64,
}

/// Make this computer the one in use for the unlocked account.
///
/// Registers a new login key with the node (which stops the other
/// computer's writes), saves it while still marked "not in use", rebuilds
/// the client with it, then publishes only fresh prekeys and the identity
/// record. Only when all of that succeeded is the account marked in use
/// here. A failure at any step leaves this computer not in use, and
/// pressing the button again is safe.
#[tauri::command]
pub async fn take_over_here(
    state: State<'_, AppState>,
    passphrase: String,
) -> CommandResult<TakeOverResult> {
    let (username, name, domain, storage_key) = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        (
            active.username.clone(),
            active.name.clone(),
            active.domain.clone(),
            active.client.storage_key(),
        )
    };
    let mut cfg = state
        .load_identity_config(&username)
        .map_err(CommandError::from)?;
    let endpoint = saved_endpoint(&cfg)?;

    let registered = mint_tsig(
        &state,
        endpoint,
        format!("{name}@{domain}"),
        passphrase.clone(),
    )
    .await
    .map_err(mint_error)?;
    // From here the node holds the new key: the other computer's writes
    // fail. This computer opens its gate inside `finish_take_over` and
    // closes it again on any failure. While it is open, ordinary writes
    // (a receive, the heartbeat) go out too, signed with the new key.
    check_zone(&registered, &domain)?;
    let publish = materialise_publish_block(
        &state,
        &username,
        storage_key.as_ref(),
        registered_input(registered),
    )?;
    cfg.publish = Some(publish);
    cfg.not_in_use_here = true;
    state
        .save_identity_config(&username, &cfg)
        .map_err(CommandError::from)?;

    // The user may have switched identity while the node answered. The key
    // is saved for the identity it was minted for, still not in use; do not
    // unlock that identity behind their back.
    let still_here = state
        .active
        .read()
        .await
        .as_ref()
        .is_some_and(|a| a.username == username);
    if !still_here {
        return Err(CommandError::new(
            "identity_changed",
            format!(
                "Another identity was opened while {username} was registering. Its new key \
                 is saved; unlock {username} and press Use it here again."
            ),
        ));
    }

    // The writer holds the old key and cannot be swapped in place, so
    // unlock again to build one with the new key. It starts gated, because
    // the config still says not in use.
    let username_for_finish = username.clone();
    init_or_unlock(
        InitOrUnlockArgs {
            username,
            passphrase,
            domain: None,
            confirm_pin_verifier: false,
        },
        state.clone(),
    )
    .await?;
    finish_take_over(&state, &username_for_finish).await
}

/// The registration endpoint saved for the account.
fn saved_endpoint(cfg: &crate::state::IdentityConfig) -> CommandResult<String> {
    cfg.publish
        .as_ref()
        .and_then(|p| p.endpoint.clone())
        .ok_or_else(|| CommandError::new("validation", NO_ENDPOINT))
}

/// Refuse a key minted for a zone other than the account's own: every
/// write would go to a zone the key cannot change.
/// The publish block to save for a key the node just registered.
fn registered_input(registered: RegisteredTsig) -> PublishConfigInput {
    PublishConfigInput {
        zone: registered.dns_zone,
        server: format!("{}:53", registered.dns_server),
        tsig_key_name: registered.key_name,
        tsig_algorithm: registered.algorithm,
        tsig_secret_path: String::new(),
        tsig_secret_base64: Some(registered.secret_base64),
        endpoint: Some(registered.endpoint),
        tsig_expires_at: registered.expires_at,
    }
}

fn check_zone(registered: &RegisteredTsig, domain: &str) -> CommandResult<()> {
    if registered.dns_zone == domain {
        return Ok(());
    }
    Err(CommandError::new(
        "validation",
        format!(
            "The node returned zone {} for an account in {domain}. Nothing was saved \
             and this computer stays not in use.",
            registered.dns_zone
        ),
    ))
}

/// The part of "Use it here" after the new key is saved and the client was
/// rebuilt with it. Split out so it can be tested without a node.
/// `username` is the identity the take-over is for. If another one became
/// active while it unlocked, nothing is opened.
pub(crate) async fn finish_take_over(
    state: &AppState,
    username: &str,
) -> CommandResult<TakeOverResult> {
    let (client, in_use) = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        if active.username != username {
            return Err(CommandError::new(
                "identity_changed",
                format!(
                    "Another identity was opened while {username} was unlocking. Unlock \
                     {username} and press Use it here again."
                ),
            ));
        }
        if !active.publish_configured {
            return Err(CommandError::new(
                "publish_unconfigured",
                "no publish (TSIG) block configured for this identity",
            ));
        }
        (Arc::clone(&active.client), Arc::clone(&active.in_use))
    };
    // Every prekey already here may also be on the other computer: keep
    // them for old messages, never publish them again. Done while the gate
    // is still shut, so no background refresh can publish one in between.
    let prekeys_retired = client.start_new_activation()?;
    in_use.store(true, Ordering::SeqCst);
    // Everything that can fail is inside, saving the result included, so a
    // reported failure always leaves the gate closed.
    let attempt = async {
        let prekeys_published = client
            .refresh_prekeys(TAKE_OVER_PREKEYS, TAKE_OVER_PREKEY_TTL)
            .await?;
        client.publish_identity(true).await?;
        let mut cfg = state
            .load_identity_config(username)
            .map_err(CommandError::from)?;
        cfg.not_in_use_here = false;
        state
            .save_identity_config(username, &cfg)
            .map_err(CommandError::from)?;
        Ok::<_, CommandError>(TakeOverResult {
            prekeys_published,
            prekeys_retired,
        })
    }
    .await;
    match attempt {
        Ok(result) => Ok(result),
        Err(e) => {
            in_use.store(false, Ordering::SeqCst);
            Err(e)
        }
    }
}

/// Stop every computer, this one included, from writing for the unlocked
/// account. Registers a new login key with the node and throws it away, so
/// no computer holds a working key until "Use it here" is pressed on one.
/// The account name stays tied to this account's signing key.
#[tauri::command]
pub async fn sign_out_everywhere(
    state: State<'_, AppState>,
    passphrase: String,
) -> CommandResult<()> {
    let (username, name, domain) = {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        (
            active.username.clone(),
            active.name.clone(),
            active.domain.clone(),
        )
    };
    let cfg = state
        .load_identity_config(&username)
        .map_err(CommandError::from)?;
    let endpoint = saved_endpoint(&cfg)?;
    // The new key replaces every computer's on the node, and is dropped
    // here without being stored. A registration for another zone replaced
    // nothing of this account's, so it must not read as signed out.
    let registered = mint_tsig(&state, endpoint, format!("{name}@{domain}"), passphrase)
        .await
        .map_err(mint_error)?;
    check_zone(&registered, &domain)?;
    drop(registered);
    finish_sign_out(&state, &username).await
}

/// The part of "Sign out every computer" after the key was replaced on the
/// node: forget this computer's copy and mark it not in use.
/// `username` is the identity the sign-out started on; the user may have
/// switched since, and only that identity is touched.
pub(crate) async fn finish_sign_out(state: &AppState, username: &str) -> CommandResult<()> {
    if let Some(active) = state.active.read().await.as_ref()
        && active.username == username
    {
        active.in_use.store(false, Ordering::SeqCst);
    }
    // Record first, then forget the key: a failure part way then leaves a
    // computer that is marked not in use, never a keyless one marked in use.
    let mut cfg = state
        .load_identity_config(username)
        .map_err(CommandError::from)?;
    cfg.not_in_use_here = true;
    state
        .save_identity_config(username, &cfg)
        .map_err(CommandError::from)?;
    crate::tsig_secret::delete(&state.identity_dir(username), username)
}

/// A node limiting registrations answers 429; say what to do about it.
/// Every other registration failure passes through unchanged.
fn mint_error(e: CommandError) -> CommandError {
    let status = e
        .details
        .as_ref()
        .and_then(|d| d.get("http_status"))
        .and_then(serde_json::Value::as_u64);
    if e.kind == "registration_failed" && status == Some(429) {
        CommandError::new("rate_limited", RATE_LIMITED)
    } else {
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicBool;

    use async_trait::async_trait;
    use dnsmesh_client::{DmpClient, DmpClientConfig};
    use dnsmesh_core::prekeys::Prekey;
    use dnsmesh_net::{DnsRecordReader, DnsRecordWriter, GatedWriter, InMemoryDnsStore, NetError};
    use tauri::Manager;
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

    use crate::state::{ActiveClient, IdentityConfig, PublishConfig, RefreshableReader};

    const USER: &str = "alice";
    const DOMAIN: &str = "mesh.local";

    /// Writes to the store until `fail` is set; then the node refuses
    /// every write for a reason that is not a login refusal.
    struct Switchable {
        store: Arc<InMemoryDnsStore>,
        fail: AtomicBool,
        refused: std::sync::atomic::AtomicU32,
    }

    impl Switchable {
        fn refuse(&self, n: &str) -> Option<NetError> {
            if self.fail.load(Ordering::SeqCst) {
                self.refused.fetch_add(1, Ordering::SeqCst);
                return Some(refused(n));
            }
            None
        }
    }

    #[async_trait]
    impl DnsRecordWriter for Switchable {
        async fn publish_txt_record(&self, n: &str, v: &str, t: u32) -> Result<bool, NetError> {
            if let Some(e) = self.refuse(n) {
                return Err(e);
            }
            self.store.publish_txt_record(n, v, t).await
        }
        async fn delete_txt_record(&self, n: &str, v: Option<&str>) -> Result<bool, NetError> {
            if let Some(e) = self.refuse(n) {
                return Err(e);
            }
            self.store.delete_txt_record(n, v).await
        }
        async fn replace_txt_rrset(&self, n: &str, v: &[String], t: u32) -> Result<bool, NetError> {
            if let Some(e) = self.refuse(n) {
                return Err(e);
            }
            self.store.replace_txt_rrset(n, v, t).await
        }
    }

    fn refused(name: &str) -> NetError {
        NetError::UpdateRejected {
            name: name.to_string(),
            server: "192.0.2.1:53".into(),
            rcode: "SERVFAIL".into(),
        }
    }

    fn writer(store: &Arc<InMemoryDnsStore>) -> Arc<Switchable> {
        Arc::new(Switchable {
            store: Arc::clone(store),
            fail: AtomicBool::new(false),
            refused: std::sync::atomic::AtomicU32::new(0),
        })
    }

    fn publish_block(state: &AppState, endpoint: Option<&str>) -> PublishConfig {
        PublishConfig {
            zone: DOMAIN.into(),
            server: "192.0.2.1:53".into(),
            tsig_key_name: "key1".into(),
            tsig_algorithm: "hmac-sha256".into(),
            tsig_secret_path: state.identity_dir(USER).join("tsig.key"),
            endpoint: endpoint.map(str::to_string),
            tsig_expires_at: None,
        }
    }

    /// An app whose unlocked identity writes through a gate to `inner`,
    /// with the gate and the config both saying "not in use here", and
    /// with `old` prekeys already published (as an imported copy has).
    async fn copied_computer(
        inner: Arc<Switchable>,
        endpoint: Option<&str>,
    ) -> (tauri::App<MockRuntime>, Arc<AtomicBool>, HashSet<u32>) {
        let store = Arc::clone(&inner.store);
        let dir = tempfile::tempdir().unwrap().keep();
        let app = mock_builder()
            .manage(AppState::new(dir))
            .build(mock_context(noop_assets()))
            .expect("mock app builds");
        let state = app.state::<AppState>();

        // Prekeys made before the copy, published while in use.
        let in_use = Arc::new(AtomicBool::new(true));
        let writer: Arc<dyn DnsRecordWriter> =
            Arc::new(GatedWriter::new(inner.clone(), Arc::clone(&in_use)));
        let client = DmpClient::new(DmpClientConfig {
            username: USER.into(),
            passphrase: "passphrase-for-alice".into(),
            domain: DOMAIN.into(),
            kdf_salt: Some(b"alice-salt-0123456789".to_vec()),
            db_path: None,
            writer,
            reader: store.clone(),
            rotation_chain_enabled: false,
        })
        .await
        .unwrap();
        client.refresh_prekeys(10, 7200).await.unwrap();
        let old: HashSet<u32> = advertised(&store, &client).await;
        assert_eq!(old.len(), 10);
        in_use.store(false, Ordering::SeqCst);

        state
            .save_identity_config(
                USER,
                &IdentityConfig {
                    publish: Some(publish_block(&state, endpoint)),
                    not_in_use_here: true,
                    ..IdentityConfig::default()
                },
            )
            .unwrap();
        *state.active.write().await = Some(ActiveClient {
            client: Arc::new(client),
            username: USER.into(),
            name: USER.into(),
            domain: DOMAIN.into(),
            publish_configured: true,
            refreshable_reader: Arc::new(RefreshableReader::new(store.clone())),
            claim_via: Vec::new(),
            in_use: Arc::clone(&in_use),
        });
        (app, in_use, old)
    }

    async fn advertised(store: &InMemoryDnsStore, client: &DmpClient) -> HashSet<u32> {
        let name = dnsmesh_core::prekeys::prekey_rrset_name(USER, DOMAIN);
        let spk = client.ed25519_signing_public_key_hex();
        let spk = <[u8; 32]>::try_from(hex::decode(spk).unwrap()).unwrap();
        store
            .query_txt_record(&name)
            .await
            .unwrap()
            .unwrap_or_default()
            .iter()
            .map(|r| Prekey::parse_and_verify(r, &spk).unwrap().prekey_id)
            .collect()
    }

    #[tokio::test]
    async fn take_over_publishes_only_fresh_prekeys_and_marks_in_use() {
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();

        let result = finish_take_over(&state, USER).await.expect("take over");
        assert_eq!(result.prekeys_published, TAKE_OVER_PREKEYS);
        assert_eq!(result.prekeys_retired, 10);

        let client = Arc::clone(&state.active.read().await.as_ref().unwrap().client);
        let now = advertised(&store, &client).await;
        assert_eq!(now.len(), TAKE_OVER_PREKEYS as usize);
        assert!(
            now.is_disjoint(&old),
            "a prekey the other computer also holds is still advertised"
        );
        assert!(in_use.load(Ordering::SeqCst), "the gate must be open now");
        assert!(
            !state.load_identity_config(USER).unwrap().not_in_use_here,
            "the next unlock must start in use"
        );
        let id_name = dnsmesh_core::identity::identity_domain(USER, DOMAIN);
        assert!(
            store.query_txt_record(&id_name).await.unwrap().is_some(),
            "the identity record must be republished"
        );
    }

    #[tokio::test]
    async fn take_over_failing_after_mint_stays_not_in_use() {
        let store = Arc::new(InMemoryDnsStore::new());
        let inner = writer(&store);
        let (app, in_use, _old) =
            copied_computer(inner.clone(), Some("https://node.example")).await;
        inner.fail.store(true, Ordering::SeqCst);
        let state = app.state::<AppState>();

        let err = finish_take_over(&state, USER)
            .await
            .expect_err("a node refusing every write must fail the take-over");
        assert!(
            inner.refused.load(Ordering::SeqCst) > 0,
            "the take-over never reached the node, so it failed for another reason: {err:?}"
        );
        assert!(
            !in_use.load(Ordering::SeqCst),
            "a failed take-over left this computer writing"
        );
        assert!(state.load_identity_config(USER).unwrap().not_in_use_here);
    }

    #[tokio::test]
    async fn take_over_without_endpoint_is_a_validation_error() {
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, _old) = copied_computer(writer(&store), None).await;

        let err = take_over_here(app.state(), "passphrase-for-alice".into())
            .await
            .expect_err("no endpoint, nothing to register with");
        assert_eq!(err.kind, "validation");
        assert_eq!(err.message, NO_ENDPOINT);
        assert!(!in_use.load(Ordering::SeqCst));
        let state = app.state::<AppState>();
        assert!(state.load_identity_config(USER).unwrap().not_in_use_here);
    }

    #[tokio::test]
    async fn sign_out_everywhere_forgets_the_secret() {
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        // In use before signing out, with a secret on disk.
        in_use.store(true, Ordering::SeqCst);
        let mut cfg = state.load_identity_config(USER).unwrap();
        cfg.not_in_use_here = false;
        state.save_identity_config(USER, &cfg).unwrap();
        let secret = crate::tsig_secret::plaintext_path(&state.identity_dir(USER));
        std::fs::write(&secret, b"base64:c2VjcmV0").unwrap();

        finish_sign_out(&state, USER).await.expect("sign out");
        assert!(!secret.exists(), "this computer still holds a login key");
        assert!(!in_use.load(Ordering::SeqCst));
        assert!(state.load_identity_config(USER).unwrap().not_in_use_here);
    }

    /// Registering from Settings mints a key that replaces every other
    /// computer's, so no prekey from before may be published again. It does
    /// not publish a fresh pool, so it must not mark this computer in use:
    /// that is what "Use it here" is for.
    #[tokio::test]
    async fn settings_reregister_retires_old_prekeys_and_keeps_the_flag() {
        use crate::commands::identity::{UpdatePublishArgs, update_publish_config};
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        let client = Arc::clone(&state.active.read().await.as_ref().unwrap().client);

        update_publish_config(
            UpdatePublishArgs {
                username: USER.into(),
                publish: Some(PublishConfigInput {
                    zone: DOMAIN.into(),
                    server: "192.0.2.1:53".into(),
                    tsig_key_name: "key2".into(),
                    tsig_algorithm: "hmac-sha256".into(),
                    tsig_secret_path: String::new(),
                    tsig_secret_base64: Some("c2VjcmV0".into()),
                    endpoint: Some("https://node.example".into()),
                    tsig_expires_at: None,
                }),
                resolvers: None,
                claim_via: None,
            },
            app.state(),
        )
        .await
        .expect("saving a freshly minted key");
        assert!(
            state.load_identity_config(USER).unwrap().not_in_use_here,
            "only Use it here, which also publishes fresh prekeys, may clear the flag"
        );

        in_use.store(true, Ordering::SeqCst);
        client.refresh_prekeys(5, 3600).await.unwrap();
        let now = advertised(&store, &client).await;
        assert_eq!(now.len(), 5);
        assert!(
            now.is_disjoint(&old),
            "a prekey from before was published again"
        );
    }

    /// "Use it here" saves the expiry the node gave the new key.
    #[test]
    fn a_registered_key_brings_its_expiry() {
        let input = registered_input(RegisteredTsig {
            key_name: "k".into(),
            algorithm: "hmac-sha256".into(),
            secret_base64: "c2VjcmV0".into(),
            dns_zone: DOMAIN.into(),
            dns_server: "192.0.2.1".into(),
            expires_at: Some(1_900_000_000),
            endpoint: "https://node.example".into(),
        });
        assert_eq!(input.tsig_expires_at, Some(1_900_000_000));
        assert_eq!(input.server, "192.0.2.1:53");
    }

    /// A freshly minted key is saved with its own expiry. (What a later
    /// save keeps is `carry_over`'s test in identity.rs.)
    #[tokio::test]
    async fn the_saved_expiry_follows_the_key() {
        use crate::commands::identity::{UpdatePublishArgs, update_publish_config};
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, _in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        let save = |secret: Option<&str>, path: String, expires: Option<i64>| UpdatePublishArgs {
            username: USER.into(),
            publish: Some(PublishConfigInput {
                zone: DOMAIN.into(),
                server: "192.0.2.1:53".into(),
                tsig_key_name: "key2".into(),
                tsig_algorithm: "hmac-sha256".into(),
                tsig_secret_path: path,
                tsig_secret_base64: secret.map(str::to_string),
                endpoint: None,
                tsig_expires_at: expires,
            }),
            resolvers: None,
            claim_via: None,
        };
        let expiry = |state: &AppState| {
            state
                .load_identity_config(USER)
                .unwrap()
                .publish
                .unwrap()
                .tsig_expires_at
        };

        update_publish_config(
            save(Some("c2VjcmV0"), String::new(), Some(1_900_000_000)),
            app.state(),
        )
        .await
        .unwrap();
        assert_eq!(expiry(&state), Some(1_900_000_000));
    }

    /// A save of the key already saved, without a fresh secret, keeps the
    /// saved expiry through the real save path, whatever expiry it sends.
    #[tokio::test]
    async fn a_resave_of_the_same_key_keeps_its_saved_expiry() {
        use crate::commands::identity::{UpdatePublishArgs, update_publish_config};
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, _in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        let mut cfg = state.load_identity_config(USER).unwrap();
        let saved = cfg.publish.as_mut().unwrap();
        saved.tsig_expires_at = Some(1_900_000_000);
        let path = saved.tsig_secret_path.display().to_string();
        state.save_identity_config(USER, &cfg).unwrap();

        update_publish_config(
            UpdatePublishArgs {
                username: USER.into(),
                publish: Some(PublishConfigInput {
                    zone: DOMAIN.into(),
                    server: "192.0.2.1:53".into(),
                    tsig_key_name: "key1".into(),
                    tsig_algorithm: "hmac-sha256".into(),
                    tsig_secret_path: path,
                    tsig_secret_base64: None,
                    endpoint: None,
                    tsig_expires_at: Some(1_800_000_000),
                }),
                resolvers: None,
                claim_via: None,
            },
            app.state(),
        )
        .await
        .unwrap();
        let after = state.load_identity_config(USER).unwrap().publish.unwrap();
        assert_eq!(after.tsig_expires_at, Some(1_900_000_000));
    }

    /// The banner's check reports the saved key's expiry for the unlocked
    /// identity, read from disk so a renewal shows at once.
    #[tokio::test]
    async fn status_reports_the_saved_key_expiry() {
        use crate::commands::identity::handover_status;
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, _in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        assert_eq!(
            handover_status(app.state()).await.unwrap().key_expires_at,
            None
        );

        let mut cfg = state.load_identity_config(USER).unwrap();
        cfg.publish.as_mut().unwrap().tsig_expires_at = Some(1_900_000_000);
        state.save_identity_config(USER, &cfg).unwrap();
        assert_eq!(
            handover_status(app.state()).await.unwrap().key_expires_at,
            Some(1_900_000_000)
        );
    }

    /// After "Sign out every computer" this computer holds no key, so the
    /// identity unlocks without publishing; the banner must still offer
    /// "Use it here" rather than hide because nothing is configured.
    #[tokio::test]
    async fn status_after_sign_out_is_not_in_use() {
        use crate::commands::identity::handover_status;
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        // Start as the computer in use, so the sign-out has to change both.
        in_use.store(true, Ordering::SeqCst);
        let mut cfg = state.load_identity_config(USER).unwrap();
        cfg.not_in_use_here = false;
        state.save_identity_config(USER, &cfg).unwrap();
        assert!(handover_status(app.state()).await.unwrap().in_use_here);

        finish_sign_out(&state, USER).await.unwrap();
        assert!(!in_use.load(Ordering::SeqCst));
        assert!(state.load_identity_config(USER).unwrap().not_in_use_here);
        // The next unlock finds no key, so publishing is not configured.
        state
            .active
            .write()
            .await
            .as_mut()
            .unwrap()
            .publish_configured = false;
        assert!(!handover_status(app.state()).await.unwrap().in_use_here);

        let mut cfg = state.load_identity_config(USER).unwrap();
        cfg.not_in_use_here = false;
        state.save_identity_config(USER, &cfg).unwrap();
        state
            .active
            .read()
            .await
            .as_ref()
            .unwrap()
            .in_use
            .store(true, Ordering::SeqCst);
        assert!(handover_status(app.state()).await.unwrap().in_use_here);
    }

    /// The writes succeeded but saving the result failed: the command
    /// reports failure, so this computer must not be left writing.
    #[tokio::test]
    async fn take_over_that_cannot_save_closes_the_gate() {
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        // The config still reads; only the save fails (its temporary file
        // cannot be created), after both publishes went through.
        let cfg = state.identity_config_path(USER);
        std::fs::create_dir(cfg.with_extension("yaml.tmp")).unwrap();

        let err = finish_take_over(&state, USER)
            .await
            .expect_err("the config cannot be written");
        assert!(
            err.message.contains("yaml"),
            "failed somewhere else: {err:?}"
        );
        assert!(
            store
                .query_txt_record(&dnsmesh_core::identity::identity_domain(USER, DOMAIN))
                .await
                .unwrap()
                .is_some(),
            "the identity was not published, so the save was never reached"
        );
        assert!(
            !in_use.load(Ordering::SeqCst),
            "a take-over that reported failure left this computer writing"
        );
        assert!(state.load_identity_config(USER).unwrap().not_in_use_here);
    }

    /// Sign-out started on one identity and the user switched to another
    /// while the node answered: only the first may lose its key.
    #[tokio::test]
    async fn sign_out_is_bound_to_the_identity_it_started_on() {
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        in_use.store(true, Ordering::SeqCst);
        let alice_secret = crate::tsig_secret::plaintext_path(&state.identity_dir(USER));
        std::fs::write(&alice_secret, b"base64:YQ==").unwrap();
        std::fs::create_dir_all(state.identity_dir("bob")).unwrap();
        state
            .save_identity_config(
                "bob",
                &IdentityConfig {
                    publish: Some(publish_block(&state, Some("https://node.example"))),
                    ..IdentityConfig::default()
                },
            )
            .unwrap();
        let bob_secret = crate::tsig_secret::plaintext_path(&state.identity_dir("bob"));
        std::fs::write(&bob_secret, b"base64:Yg==").unwrap();

        finish_sign_out(&state, "bob").await.unwrap();
        assert!(!bob_secret.exists());
        assert!(state.load_identity_config("bob").unwrap().not_in_use_here);
        assert!(
            alice_secret.exists(),
            "the identity now active lost its key"
        );
        assert!(
            in_use.load(Ordering::SeqCst),
            "the identity now active was gated"
        );
    }

    /// The node refused the key while the app was unlocked, and the user
    /// locked before any status check: the next unlock must still start
    /// gated.
    #[tokio::test]
    async fn lock_records_a_refusal_seen_since_unlock() {
        use crate::commands::identity::lock_identity;
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, _in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        let mut cfg = state.load_identity_config(USER).unwrap();
        cfg.not_in_use_here = false;
        state.save_identity_config(USER, &cfg).unwrap();

        lock_identity(app.state()).await.unwrap();
        assert!(state.load_identity_config(USER).unwrap().not_in_use_here);
    }

    /// The writer saw a refusal (gate closed in memory) and the user saved
    /// Settings before any status check wrote it down: the save must keep
    /// the computer not in use, not copy the stale "in use" from disk.
    #[tokio::test]
    async fn settings_save_keeps_a_gate_closed_in_memory() {
        use crate::commands::identity::{UpdatePublishArgs, update_publish_config};
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, _in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        let mut cfg = state.load_identity_config(USER).unwrap();
        cfg.not_in_use_here = false;
        state.save_identity_config(USER, &cfg).unwrap();
        let path = cfg.publish.as_ref().unwrap().tsig_secret_path.clone();
        std::fs::write(state.identity_dir(USER).join(&path), b"base64:YQ==").unwrap();

        update_publish_config(
            UpdatePublishArgs {
                username: USER.into(),
                publish: Some(PublishConfigInput {
                    zone: DOMAIN.into(),
                    server: "192.0.2.1:53".into(),
                    tsig_key_name: "key".into(),
                    tsig_algorithm: "hmac-sha256".into(),
                    tsig_secret_path: path.display().to_string(),
                    tsig_secret_base64: None,
                    endpoint: Some("https://node.example".into()),
                    tsig_expires_at: None,
                }),
                resolvers: None,
                claim_via: None,
            },
            app.state(),
        )
        .await
        .expect("saving settings");
        assert!(state.load_identity_config(USER).unwrap().not_in_use_here);
    }

    /// Sign-out must record "not in use" before it throws the key away: if
    /// recording fails, the key is still there and nothing claims success.
    #[tokio::test]
    async fn sign_out_that_cannot_record_keeps_the_key() {
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, _in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        let secret = crate::tsig_secret::plaintext_path(&state.identity_dir(USER));
        std::fs::write(&secret, b"base64:YQ==").unwrap();
        let cfg = state.identity_config_path(USER);
        std::fs::remove_file(&cfg).unwrap();
        std::fs::create_dir(&cfg).unwrap();

        finish_sign_out(&state, USER)
            .await
            .expect_err("the config cannot be written");
        assert!(secret.exists(), "the key was deleted with nothing recorded");
    }

    /// Another identity became active while "Use it here" unlocked: its
    /// gate must stay shut and nothing may be published for it.
    #[tokio::test]
    async fn take_over_for_another_identity_opens_nothing() {
        let store = Arc::new(InMemoryDnsStore::new());
        let (app, in_use, _old) =
            copied_computer(writer(&store), Some("https://node.example")).await;
        let state = app.state::<AppState>();
        let err = finish_take_over(&state, "bob")
            .await
            .expect_err("alice is active, not bob");
        assert_eq!(err.kind, "identity_changed");
        assert!(!in_use.load(Ordering::SeqCst));
    }

    #[test]
    fn rate_limit_is_a_rate_limited_error() {
        let node = CommandError::with_details(
            "registration_failed",
            "tsig-confirm failed: HTTP 429 Too Many Requests",
            serde_json::json!({ "stage": "confirm", "http_status": 429 }),
        );
        let e = mint_error(node);
        assert_eq!(e.kind, "rate_limited");
        assert_eq!(e.message, RATE_LIMITED);
        let other = CommandError::with_details(
            "registration_failed",
            "node rejected the signature (401). Re-check the passphrase.",
            serde_json::json!({ "stage": "confirm", "http_status": 401 }),
        );
        assert_eq!(mint_error(other).kind, "registration_failed");
    }
}
