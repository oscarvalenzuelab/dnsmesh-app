//! Identity commands: init/unlock, show, publish, refresh prekeys, plus
//! the multi-identity list/switch surface.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use tauri::State;

use dnsmesh_client::{DmpClient, DmpClientConfig};
use dnsmesh_core::crypto::DmpCrypto;

use crate::error::{CommandError, CommandResult};
use std::sync::Arc;

use crate::state::{
    ActiveClient, AppState, IdentityConfig, IdentityIndex, IdentityIndexEntry, PublishConfig,
    RefreshableReader, build_reader, build_writer, sanitize_username,
};

/// Length of the per-identity Argon2id salt we mint on first creation.
/// 16 bytes is well above dnsmesh-core's 8-byte floor.
const KDF_SALT_BYTES: usize = 16;

/// SDK-default Argon2id salt — what `DmpCrypto::from_passphrase(pass,
/// None)` uses. Legacy identities created before per-identity salts are
/// pinned to this value so the same passphrase keeps unlocking them.
const SDK_DEFAULT_KDF_SALT: &[u8] = dnsmesh_core::DEFAULT_ARGON2_SALT;

/// Federation zones a brand-new identity opts into walking on receive.
///
/// Cross-zone first-contact needs the receiver to walk the sender's
/// home zone (the `receive_via_claim` path), otherwise a claim record
/// the sender publishes there never gets discovered. Out of the box
/// we seed every new identity with the public federation zones so a
/// stranger sending from any of them lands in the receiver's intro
/// queue. Users can edit the list in Settings → Claim-via zones.
const DEFAULT_CLAIM_VIA_ZONES: &[&str] = &["dmp.dnsmesh.io", "dmp.dnsmesh.de", "dmp.dnsmesh.pro"];

/// Populate `cfg.claim_via` with the federation defaults for a brand-new
/// identity. No-op when the user already has a value (including an empty
/// list — that's a deliberate "walk nothing" choice we won't overwrite).
/// Existing identities created before this default shipped are left
/// alone; they can opt in via Settings.
fn ensure_default_claim_via(
    cfg: &mut IdentityConfig,
    state: &AppState,
    username: &str,
    own_domain: &str,
) -> CommandResult<()> {
    if cfg.claim_via.is_some() {
        return Ok(());
    }
    let db_path = state.identity_db_path(username);
    if db_path.exists() {
        return Ok(());
    }
    let zones: Vec<String> = DEFAULT_CLAIM_VIA_ZONES
        .iter()
        .filter(|z| **z != own_domain)
        .map(|z| (*z).to_string())
        .collect();
    cfg.claim_via = Some(zones);
    state
        .save_identity_config(username, cfg)
        .map_err(CommandError::from)?;
    Ok(())
}

/// Read or generate the per-identity KDF salt. Persists the result so
/// subsequent unlocks don't need to re-detect.
fn ensure_kdf_salt(
    cfg: &mut IdentityConfig,
    state: &AppState,
    username: &str,
) -> CommandResult<Vec<u8>> {
    if let Some(b64) = cfg.kdf_salt_base64.as_deref() {
        let bytes = BASE64_STANDARD.decode(b64).map_err(|e| {
            CommandError::new(
                "io",
                format!("kdf_salt_base64 in {username}/config.yaml is malformed: {e}"),
            )
        })?;
        if bytes.len() < 8 {
            let actual = bytes.len();
            return Err(CommandError::new(
                "io",
                format!(
                    "kdf_salt_base64 in {username}/config.yaml decodes to {actual} bytes; need at least 8"
                ),
            ));
        }
        return Ok(bytes);
    }
    let db_path = state.identity_db_path(username);
    let bytes = if db_path.exists() {
        // Legacy identity, no salt recorded: pin to the SDK default so
        // the existing passphrase still unlocks.
        SDK_DEFAULT_KDF_SALT.to_vec()
    } else {
        // Fresh identity: mint a random per-identity salt.
        let mut bytes = vec![0u8; KDF_SALT_BYTES];
        rand::thread_rng().fill_bytes(&mut bytes);
        bytes
    };
    cfg.kdf_salt_base64 = Some(BASE64_STANDARD.encode(&bytes));
    state
        .save_identity_config(username, cfg)
        .map_err(CommandError::from)?;
    Ok(bytes)
}

/// Snapshot of the unlocked identity returned to the UI. Pubkeys are
/// hex-encoded; `publish_configured` lets the UI disable Publish when
/// no TSIG block is wired.
#[derive(Debug, Clone, Serialize)]
pub struct IdentityInfo {
    /// Local key every command takes.
    pub username: String,
    /// The name others see. Differs from `username` only for a second
    /// identity using a name that is already a key here.
    pub name: String,
    pub domain: String,
    pub user_id_hex: String,
    pub x25519_public_key_hex: String,
    pub ed25519_signing_public_key_hex: String,
    pub publish_configured: bool,
}

impl IdentityInfo {
    fn from_active(active: &ActiveClient) -> Self {
        Self {
            username: active.username.clone(),
            name: active.name.clone(),
            domain: active.domain.clone(),
            user_id_hex: hex::encode(active.client.user_id()),
            x25519_public_key_hex: active.client.x25519_public_key_hex(),
            ed25519_signing_public_key_hex: active.client.ed25519_signing_public_key_hex(),
            publish_configured: active.publish_configured,
        }
    }
}

/// Constant-time byte equality. The values compared here are public
/// keys, so this is belt-and-braces rather than a strict requirement —
/// but an unlock check is exactly the kind of code that shouldn't grow a
/// data-dependent early return later.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Outcome of checking a derived identity against the stored verifier.
///
/// Split out from [`init_or_unlock`] as a pure function so the decision
/// table is unit-testable — the command itself needs a `tauri::State`,
/// which isn't constructible in unit tests.
#[derive(Debug, Clone, PartialEq, Eq)]
enum VerifierDecision {
    /// Passphrase is good. `pin` carries a verifier to persist when this
    /// identity didn't have one yet.
    Accept { pin: Option<String> },
    /// A verifier is stored and the derived key doesn't match it.
    WrongPassphrase,
    /// Pre-verifier identity, and the caller hasn't confirmed that the
    /// passphrase just typed is the correct one.
    NeedsConfirmation,
}

/// Decide what an unlock should do, given the stored verifier and the
/// identity actually derived from the supplied passphrase.
fn decide_verifier(
    stored: Option<&str>,
    derived_spk_hex: &str,
    identity_existed: bool,
    confirm_pin: bool,
) -> VerifierDecision {
    match stored {
        Some(expected) => {
            if ct_eq(expected.as_bytes(), derived_spk_hex.as_bytes()) {
                VerifierDecision::Accept { pin: None }
            } else {
                VerifierDecision::WrongPassphrase
            }
        }
        // Pre-verifier identity: no local evidence of which passphrase is
        // correct, so we can't validate — only decline to guess. Pinning
        // whatever was typed would make a typo permanent and, with a TSIG
        // block configured, let the unlock heartbeat republish the
        // identity record under the wrong keypair.
        None if identity_existed => {
            if confirm_pin {
                VerifierDecision::Accept {
                    pin: Some(derived_spk_hex.to_string()),
                }
            } else {
                VerifierDecision::NeedsConfirmation
            }
        }
        // Brand-new identity: this passphrase defines it, so it's correct
        // by construction. Pin so later unlocks are checked.
        None => VerifierDecision::Accept {
            pin: Some(derived_spk_hex.to_string()),
        },
    }
}

/// Apply [`decide_verifier`] and persist a newly-minted verifier.
///
/// `Ok(())` means the passphrase is authenticated and the caller may go on
/// to publish active state. Every error path is side-effect-free.
/// Apply [`decide_verifier`], rejecting a passphrase this identity's pinned
/// verifier disagrees with.
///
/// Returns the verifier still to be recorded, if any. Deliberately does
/// **not** persist it: the caller must wait until the database has opened
/// successfully. Pinning earlier is a lockout hazard — for an identity with
/// an encrypted database but no verifier yet (a CLI import, say), a typo'd
/// passphrase that the user confirms at the prompt would record the wrong
/// verifier, and every later unlock with the *real* passphrase would then be
/// rejected against it. Waiting for the open means a wrong passphrase fails
/// on the database instead and nothing is written.
///
/// Every error path here is side-effect-free.
fn enforce_verifier(
    stored_verifier: Option<&str>,
    username: &str,
    derived_spk_hex: &str,
    identity_existed: bool,
    confirm_pin: bool,
) -> CommandResult<Option<String>> {
    match decide_verifier(
        stored_verifier,
        derived_spk_hex,
        identity_existed,
        confirm_pin,
    ) {
        VerifierDecision::WrongPassphrase => Err(CommandError::new(
            "wrong_passphrase",
            "wrong passphrase for this identity",
        )),
        VerifierDecision::NeedsConfirmation => Err(CommandError::with_details(
            "verifier_unpinned",
            "this identity was created before passphrase verification; \
             confirm the passphrase is correct to record it",
            serde_json::json!({
                "username": username,
                "derived_signing_public_key_hex": derived_spk_hex,
            }),
        )),
        VerifierDecision::Accept { pin } => Ok(pin),
    }
}

/// Which identity an unlock is for, and under what names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    /// Local key: directory, config, keyring entry, index entry.
    key: String,
    /// The name published to the network.
    name: String,
    domain: String,
}

/// Settle which identity `requested` means.
///
/// A network name never contains `@`, so a request that does is a local key
/// and only ever reopens. Without a zone, `requested` is a local key and must
/// already exist. With a zone and no `@`, it is the name to use there: the
/// identity already holding that name in that zone is reopened, and a new one
/// is created otherwise. The same name in another zone is a different
/// identity, so when the bare name is already a key the new one is kept under
/// `name@zone`.
fn resolve_target(
    index: &IdentityIndex,
    requested: &str,
    supplied: Option<&str>,
) -> CommandResult<Target> {
    let of = |e: &IdentityIndexEntry| Target {
        key: e.username.clone(),
        name: e.network_name().to_string(),
        domain: e.domain.clone(),
    };
    let zone = supplied.map(str::trim).filter(|d| !d.is_empty());
    let same_zone = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let by_key = index.identities.iter().find(|e| e.username == requested);

    let Some(zone) = zone.filter(|_| !requested.contains('@')) else {
        let e = by_key.ok_or_else(|| match zone {
            Some(_) => CommandError::new("validation", "a name cannot contain '@'"),
            None => CommandError::new("validation", "domain is required to create a new identity"),
        })?;
        if let Some(zone) = zone
            && !same_zone(zone, &e.domain)
        {
            return Err(CommandError::new(
                "validation",
                format!(
                    "identity {} is registered under domain {} but {} was supplied",
                    requested, e.domain, zone
                ),
            ));
        }
        return Ok(of(e));
    };

    if let Some(e) = index
        .identities
        .iter()
        .find(|e| e.network_name() == requested && same_zone(&e.domain, zone))
    {
        return Ok(of(e));
    }
    let key = if by_key.is_some() {
        sanitize_username(&format!("{requested}@{zone}"))?
    } else {
        requested.to_string()
    };
    if let Some(e) = index.identities.iter().find(|e| e.username == key) {
        // `name@zone` is taken by an identity whose own name is something else,
        // which only a hand-renamed import can produce.
        return Err(CommandError::new(
            "validation",
            format!(
                "{} is already used on this device by {}@{}",
                key,
                e.network_name(),
                e.domain
            ),
        ));
    }
    Ok(Target {
        key,
        name: requested.to_string(),
        domain: zone.to_string(),
    })
}

/// Fetch this identity's TSIG secret, if publishing is configured.
///
/// Reads the OS credential store (or the sealed fallback) and migrates any
/// plaintext `tsig.key` an import or archive restore left behind. Needs the
/// storage key, which is why it happens here rather than inside
/// `build_writer`.
fn resolve_tsig_secret(
    state: &AppState,
    username: &str,
    publish: Option<&PublishConfig>,
    storage_key: &[u8],
) -> CommandResult<Option<Vec<u8>>> {
    let Some(p) = publish else {
        return Ok(None);
    };
    crate::tsig_secret::peek(
        &state.identity_dir(username),
        username,
        storage_key,
        Some(p.tsig_secret_path.as_path()),
    )
}

/// Args for [`init_or_unlock`].
///
/// `domain` is required the first time we see a username; on subsequent
/// unlocks the on-disk index is the source of truth.
#[derive(Debug, Clone, Deserialize)]
pub struct InitOrUnlockArgs {
    pub username: String,
    pub passphrase: String,
    /// Mesh zone. Required for first-time creation.
    #[serde(default)]
    pub domain: Option<String>,
    /// Opt in to pinning a passphrase verifier for a pre-verifier
    /// identity. Only consulted when the identity exists on disk and has
    /// no `verifier_spk_hex` yet.
    ///
    /// Defaults to false so the safe path is the default: such an unlock
    /// fails with `verifier_unpinned` rather than silently trusting
    /// whatever was typed. The UI re-submits with this set once the user
    /// has confirmed the passphrase is the right one.
    #[serde(default)]
    pub confirm_pin_verifier: bool,
}

/// Open or re-open an identity, replacing whatever was previously active.
///
/// First-time use: `domain` must be set. Creates the per-identity
/// directory + sqlite db, opens a `DmpClient`, and registers the
/// identity in the index.
///
/// Re-open: `domain` may be omitted; the index supplies it.
#[tauri::command]
pub async fn init_or_unlock(
    args: InitOrUnlockArgs,
    state: State<'_, AppState>,
) -> CommandResult<IdentityInfo> {
    unlock(args, &state).await
}

async fn unlock(args: InitOrUnlockArgs, state: &AppState) -> CommandResult<IdentityInfo> {
    let requested = sanitize_username(&args.username)?;
    if args.passphrase.is_empty() {
        return Err(CommandError::new(
            "validation",
            "passphrase must not be empty",
        ));
    }

    let mut index = state.load_index().map_err(CommandError::from)?;
    let Target {
        key: username,
        name,
        domain,
    } = resolve_target(&index, &requested, args.domain.as_deref())?;

    // Materialise the per-identity directory before we open sqlite.
    let dir = state.identity_dir(&username);
    std::fs::create_dir_all(&dir).map_err(CommandError::from)?;
    let db_path = state.identity_db_path(&username);
    // Capture this before anything can create the file — `DmpClient::new`
    // opens sqlite, which materialises it. Distinguishes "creating a new
    // identity" (pin a verifier) from "re-opening an existing one"
    // (check the verifier).
    let identity_existed = db_path.exists();
    let mut cfg = state
        .load_identity_config(&username)
        .map_err(CommandError::from)?;

    let kdf_salt = ensure_kdf_salt(&mut cfg, state, &username)?;
    ensure_default_claim_via(&mut cfg, state, &username, &domain)?;

    // Authenticate the passphrase before anything opens the database.
    //
    // This has to happen ahead of `DmpClient::new`, not after it. The
    // database is SQLCipher-encrypted under a key derived from this same
    // passphrase, so a wrong one makes the open fail first — with sqlite's
    // "file is not a database", which reads as corruption rather than as a
    // bad passphrase, and never reaches the verifier at all.
    //
    // Costs a second Argon2id pass, since `DmpClient::new` derives again
    // internally from the passphrase string. Worth it: it buys the correct
    // error and keeps every side effect, including creating the database
    // file, behind the check.
    let precheck = DmpCrypto::from_passphrase(&args.passphrase, Some(&kdf_salt))
        .map_err(|e| CommandError::new("internal", format!("deriving identity: {e}")))?;
    let derived_spk_hex = hex::encode(precheck.signing_public_key_bytes());
    // Same key the SDK uses for the database; needed below for the TSIG
    // secret's sealed fallback on platforms without a credential store.
    let precheck_storage_key = precheck.derive_storage_key();
    drop(precheck);
    // Any verifier to record is held back until the database has opened —
    // see `enforce_verifier` for why pinning before that is a lockout risk.
    let pending_verifier_pin = enforce_verifier(
        cfg.verifier_spk_hex.as_deref(),
        &username,
        &derived_spk_hex,
        identity_existed,
        args.confirm_pin_verifier,
    )?;

    let tsig_secret = resolve_tsig_secret(
        state,
        &username,
        cfg.publish.as_ref(),
        precheck_storage_key.as_ref(),
    )?;

    let inner_reader = build_reader(cfg.resolvers.as_deref()).map_err(CommandError::from)?;
    let refreshable_reader = Arc::new(RefreshableReader::new(inner_reader));
    let in_use = Arc::new(std::sync::atomic::AtomicBool::new(!cfg.not_in_use_here));
    let (writer, publish_configured) =
        build_writer(cfg.publish.as_ref(), tsig_secret, Arc::clone(&in_use))
            .map_err(CommandError::from)?;

    let client_cfg = DmpClientConfig {
        username: name.clone(),
        passphrase: args.passphrase,
        domain: domain.clone(),
        kdf_salt: Some(kdf_salt),
        db_path: Some(db_path),
        writer,
        reader: refreshable_reader.clone(),
        // Rotation-chain walk is opt-in pending external audit of the
        // wire format; mirrors the SDK and CLI defaults.
        rotation_chain_enabled: false,
    };
    // The passphrase was authenticated above, before the database was
    // opened. By here a failure is a genuine storage or config problem, not
    // a wrong passphrase — including `legacy_plaintext_db` for a database
    // written before at-rest encryption, which no passphrase can open.
    let client = DmpClient::new(client_cfg).await?;
    debug_assert_eq!(
        derived_spk_hex,
        client.ed25519_signing_public_key_hex(),
        "verifier precheck and the constructed client disagree on the identity",
    );

    // The open succeeded, so the passphrase genuinely decrypts this
    // database. Only now is it safe to re-key the TSIG secret: doing it
    // earlier could seal a plaintext secret under a key derived from a
    // wrong-but-confirmed passphrase and delete the only readable copy.
    if let Some(p) = cfg.publish.as_ref() {
        crate::tsig_secret::adopt_plaintext(
            &state.identity_dir(&username),
            &username,
            precheck_storage_key.as_ref(),
            Some(p.tsig_secret_path.as_path()),
        )?;
    }

    // Only now is it safe to record a first-time verifier.
    if let Some(spk) = pending_verifier_pin {
        cfg.verifier_spk_hex = Some(spk);
        state
            .save_identity_config(&username, &cfg)
            .map_err(CommandError::from)?;
    }

    let active = ActiveClient {
        client: Arc::new(client),
        username: username.clone(),
        name: name.clone(),
        domain: domain.clone(),
        publish_configured,
        refreshable_reader,
        claim_via: cfg.claim_via.clone().unwrap_or_default(),
        in_use,
    };

    if !index.identities.iter().any(|e| e.username == username) {
        index.identities.push(IdentityIndexEntry::new(
            username.clone(),
            domain.clone(),
            &name,
        ));
    }
    index.active = Some(username.clone());
    state.save_index(&index).map_err(CommandError::from)?;

    let info = IdentityInfo::from_active(&active);
    install_active(state, active).await;
    Ok(info)
}

/// Return information about the currently-active identity, if any.
#[tauri::command]
pub async fn get_identity_info(state: State<'_, AppState>) -> CommandResult<Option<IdentityInfo>> {
    let guard = state.active.read().await;
    Ok(guard.as_ref().map(IdentityInfo::from_active))
}

/// Publish the active identity's signed record to DNS.
///
/// Always advertises DMPv2 capability (`versions = [1, 2]`) so v2-aware
/// senders can wrap their plaintext in a DMPv2 envelope and the desktop
/// can render a SPK-verified `sender_label` for first-contact messages.
/// The desktop is the canonical first-contact-friendly DMP client; v1
/// senders keep working unchanged (the recipient just falls back to a
/// hex SPK in the inbox row).
#[tauri::command]
pub async fn publish_identity(state: State<'_, AppState>) -> CommandResult<()> {
    let guard = state.active.read().await;
    let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
    if !active.publish_configured {
        return Err(CommandError::new(
            "publish_unconfigured",
            "no publish (TSIG) block configured for this identity",
        ));
    }
    active.client.publish_identity(true).await?;
    Ok(())
}

/// Generate + publish a fresh pool of one-time prekeys.
#[derive(Debug, Clone, Deserialize)]
pub struct RefreshPrekeysArgs {
    /// How many prekeys to generate.
    #[serde(default = "default_prekey_count")]
    pub count: u32,
    /// TTL per published prekey TXT, in seconds. Zero = SDK default (24h).
    #[serde(default)]
    pub ttl_seconds: u64,
}

fn default_prekey_count() -> u32 {
    50
}

/// Result of [`refresh_prekeys`] — number of prekeys actually accepted
/// by the writer.
#[derive(Debug, Clone, Serialize)]
pub struct RefreshPrekeysResult {
    pub published: u32,
}

#[tauri::command]
pub async fn refresh_prekeys(
    args: RefreshPrekeysArgs,
    state: State<'_, AppState>,
) -> CommandResult<RefreshPrekeysResult> {
    let guard = state.active.read().await;
    let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
    if !active.publish_configured {
        return Err(CommandError::new(
            "publish_unconfigured",
            "no publish (TSIG) block configured for this identity",
        ));
    }
    let published = active
        .client
        .refresh_prekeys(args.count, args.ttl_seconds)
        .await?;
    Ok(RefreshPrekeysResult { published })
}

/// One row in [`list_identities`].
#[derive(Debug, Clone, Serialize)]
pub struct IdentitySummary {
    /// Local key every command takes.
    pub username: String,
    /// The name others see.
    pub name: String,
    pub domain: String,
    /// True iff this identity is currently unlocked in memory. NOT a
    /// function of the on-disk `index.active` hint, which survives a
    /// restart even when no client is unlocked.
    pub is_active: bool,
}

#[tauri::command]
pub async fn list_identities(state: State<'_, AppState>) -> CommandResult<Vec<IdentitySummary>> {
    let index = state.load_index().map_err(CommandError::from)?;
    // Source of truth for "active" is the in-memory client. The index's
    // `active` field is only a default-to hint for next launch.
    let active = state
        .active
        .read()
        .await
        .as_ref()
        .map(|c| c.username.clone());
    Ok(index
        .identities
        .iter()
        .map(|entry| IdentitySummary {
            username: entry.username.clone(),
            name: entry.network_name().to_string(),
            domain: entry.domain.clone(),
            is_active: Some(&entry.username) == active.as_ref(),
        })
        .collect())
}

/// Drop the active client (lock). Also clears the on-disk
/// `index.active` pointer so a subsequent `list_identities` returns no
/// row flagged active.
#[tauri::command]
pub async fn lock_identity(state: State<'_, AppState>) -> CommandResult<()> {
    // A refusal the writer saw since unlock may not be on disk yet (the
    // status check runs once a minute). Record it before the client goes.
    record_closed_gate(&state).await;
    *state.active.write().await = None;
    let mut index = state.load_index().map_err(CommandError::from)?;
    if index.active.is_some() {
        index.active = None;
        state.save_index(&index).map_err(CommandError::from)?;
    }
    Ok(())
}

/// Snapshot of the per-identity config surfaced to the Settings page.
#[derive(Debug, Clone, Serialize)]
pub struct IdentityConfigView {
    pub username: String,
    pub publish: Option<PublishConfigView>,
    pub resolvers: Vec<String>,
    /// Claim-via provider zones used for cross-zone first-contact
    /// delivery. Empty when the identity hasn't opted into a
    /// provider.
    pub claim_via: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublishConfigView {
    pub zone: String,
    pub server: String,
    pub tsig_key_name: String,
    pub tsig_algorithm: String,
    pub tsig_secret_path: String,
    /// The node's HTTPS address, when one was remembered at registration.
    pub endpoint: Option<String>,
}

#[tauri::command]
pub async fn get_identity_config(
    username: String,
    state: State<'_, AppState>,
) -> CommandResult<IdentityConfigView> {
    let username = sanitize_username(&username)?;
    let cfg = state
        .load_identity_config(&username)
        .map_err(CommandError::from)?;
    Ok(IdentityConfigView {
        username,
        publish: cfg.publish.map(|p| PublishConfigView {
            zone: p.zone,
            server: p.server,
            tsig_key_name: p.tsig_key_name,
            tsig_algorithm: p.tsig_algorithm,
            tsig_secret_path: p.tsig_secret_path.to_string_lossy().into_owned(),
            endpoint: p.endpoint,
        }),
        resolvers: cfg.resolvers.unwrap_or_default(),
        claim_via: cfg.claim_via.unwrap_or_default(),
    })
}

/// Args for [`update_publish_config`].
#[derive(Debug, Clone, Deserialize)]
pub struct UpdatePublishArgs {
    pub username: String,
    /// Setting `publish` to `None` removes the block entirely (read-only mode).
    #[serde(default)]
    pub publish: Option<PublishConfigInput>,
    #[serde(default)]
    pub resolvers: Option<Vec<String>>,
    /// Claim-via provider zones for cross-zone first-contact. `None`
    /// leaves the existing value untouched; `Some(empty)` clears it.
    #[serde(default)]
    pub claim_via: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PublishConfigInput {
    pub zone: String,
    pub server: String,
    pub tsig_key_name: String,
    #[serde(default = "default_tsig_algo")]
    pub tsig_algorithm: String,
    /// Path to the on-disk TSIG secret. If empty, `tsig_secret_base64`
    /// must be set: the host writes it to `<identity-dir>/tsig.key`
    /// (mode 0600 on Unix) and uses that path. Used by the
    /// `register_tsig` flow where the secret is in memory.
    #[serde(default)]
    pub tsig_secret_path: String,
    /// Raw TSIG secret as base64 (no `base64:` prefix). When present,
    /// the host materialises it as `<identity-dir>/tsig.key`.
    #[serde(default)]
    pub tsig_secret_base64: Option<String>,
    /// The node's HTTPS address (`register_tsig`'s `endpoint`). `None`
    /// keeps the one already saved for the same zone.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// When the node stops accepting this key (`register_tsig`'s
    /// `expires_at`). Only read with a fresh secret; otherwise the saved
    /// expiry of the same key is kept.
    #[serde(default)]
    pub tsig_expires_at: Option<i64>,
}

/// An endpoint as saved: checked by the same rule the wall applies before
/// use ([`crate::commands::wall::parse_endpoint`]). Blank is `None`.
fn clean_endpoint(endpoint: Option<&str>) -> Result<Option<String>, CommandError> {
    let Some(e) = endpoint.map(str::trim).filter(|e| !e.is_empty()) else {
        return Ok(None);
    };
    crate::commands::wall::parse_endpoint(e)
        .map(Some)
        .map_err(|why| CommandError::new("validation", format!("publish.endpoint {why}")))
}

/// A save that names no endpoint keeps the one already saved, as long as
/// it is for the same zone.
fn carry_endpoint(publish: &mut PublishConfig, prior: Option<&PublishConfig>) {
    if publish.endpoint.is_none()
        && let Some(prior) = prior.filter(|p| p.zone.eq_ignore_ascii_case(&publish.zone))
    {
        publish.endpoint.clone_from(&prior.endpoint);
    }
}

/// What a save keeps from the saved publish block: the node's address, and
/// the key's expiry.
///
/// Only a freshly minted secret brings its own expiry, the one the node
/// gave it. Any other save is the key already saved or one typed in by
/// hand: it gets the saved expiry when it is the same key (same zone and
/// key name), and none otherwise. An expiry sent with it is ignored, so
/// one key's date can never land on another key.
fn carry_over(
    mut publish: PublishConfig,
    prior: Option<&PublishConfig>,
    fresh_key: bool,
) -> PublishConfig {
    carry_endpoint(&mut publish, prior);
    if !fresh_key {
        publish.tsig_expires_at = prior
            .filter(|p| {
                p.zone.eq_ignore_ascii_case(&publish.zone)
                    && p.tsig_key_name == publish.tsig_key_name
            })
            .and_then(|p| p.tsig_expires_at);
    }
    publish
}

fn default_tsig_algo() -> String {
    "hmac-sha256".to_string()
}

/// File name used for the auto-materialised TSIG secret.
const TSIG_SECRET_FILE: &str = "tsig.key";

/// Decide the on-disk `tsig_secret_path`, materialising the secret file
/// if the caller passed raw bytes via `tsig_secret_base64`. Refuses if
/// both fields are empty.
pub(crate) fn materialise_publish_block(
    state: &AppState,
    username: &str,
    storage_key: &[u8],
    input: PublishConfigInput,
) -> Result<PublishConfig, CommandError> {
    // Checked before the secret is written, so a bad endpoint leaves nothing behind.
    let endpoint = clean_endpoint(input.endpoint.as_deref())?;
    let path_str = input.tsig_secret_path.trim();
    let secret_b64 = input
        .tsig_secret_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let final_path = match (path_str.is_empty(), secret_b64) {
        (false, None) => std::path::PathBuf::from(path_str),
        (_, Some(b64)) => {
            // Validate the base64 before touching the filesystem so a
            // bad payload doesn't leave a half-written secret behind.
            use base64::Engine as _;
            use base64::engine::general_purpose::STANDARD as BASE64;
            BASE64.decode(b64).map_err(|e| {
                CommandError::new(
                    "validation",
                    format!("tsig_secret_base64 is not valid base64: {e}"),
                )
            })?;
            let dir = state.identity_dir(username);
            std::fs::create_dir_all(&dir).map_err(CommandError::from)?;
            let body = format!("base64:{b64}");
            // Straight into the credential store (or the sealed fallback);
            // never staged as a plaintext file on the way.
            crate::tsig_secret::store(&dir, username, body.as_bytes(), storage_key)?;
            dir.join(TSIG_SECRET_FILE)
        }
        (true, None) => {
            return Err(CommandError::new(
                "validation",
                "publish.tsig_secret_path or publish.tsig_secret_base64 must be set",
            ));
        }
    };

    Ok(PublishConfig {
        endpoint,
        zone: input.zone,
        server: input.server,
        tsig_key_name: input.tsig_key_name,
        tsig_algorithm: input.tsig_algorithm,
        tsig_secret_path: final_path,
        tsig_expires_at: input.tsig_expires_at,
    })
}

/// Persist publish/resolver settings for an identity. If the identity
/// is the active one, the in-memory client is dropped so the next
/// unlock picks up the new writer.
#[tauri::command]
pub async fn update_publish_config(
    args: UpdatePublishArgs,
    state: State<'_, AppState>,
) -> CommandResult<IdentityConfigView> {
    let username = sanitize_username(&args.username)?;

    // Configuring publish requires the identity to be unlocked: the TSIG
    // secret is stored under its at-rest key on platforms without a
    // credential store, and there is no way to derive that while locked.
    // A secret supplied here was just minted (Settings' Register): the
    // node replaced every other computer's key with it, so prekeys from
    // before must never be published again. It does not publish a fresh
    // pool, so it does not mark this computer in use; "Use it here" does.
    let fresh_key = args.publish.as_ref().is_some_and(|p| {
        p.tsig_secret_base64
            .as_deref()
            .is_some_and(|b| !b.trim().is_empty())
    });
    let mut active_client = None;
    let publish = match args.publish {
        Some(p) => {
            let storage_key = {
                let guard = state.active.read().await;
                let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
                if active.username != username {
                    return Err(CommandError::new(
                        "validation",
                        format!(
                            "can only configure publish for the unlocked identity; \
                             `{}` is active but `{username}` was supplied",
                            active.username
                        ),
                    ));
                }
                active_client = Some(Arc::clone(&active.client));
                active.client.storage_key()
            };
            Some(materialise_publish_block(
                &state,
                &username,
                storage_key.as_ref(),
                p,
            )?)
        }
        None => None,
    };
    // Preserve the existing kdf_salt_base64 — clobbering it would lock
    // the user out (same passphrase would no longer derive the same key).
    let prior = state
        .load_identity_config(&username)
        .map_err(CommandError::from)?;
    let publish = publish.map(|p| carry_over(p, prior.publish.as_ref(), fresh_key));
    // `claim_via: None` in the args preserves the prior value (so a
    // settings-page save that only touches publish doesn't wipe the
    // user's configured provider zones). `Some(vec![])` clears it.
    let claim_via = match args.claim_via {
        Some(zones) => {
            let cleaned: Vec<String> = zones
                .into_iter()
                .map(|z| z.trim().to_string())
                .filter(|z| !z.is_empty())
                .collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        }
        None => prior.claim_via.clone(),
    };
    let gate_closed_in_memory = state.active.read().await.as_ref().is_some_and(|a| {
        a.username == username
            && a.publish_configured
            && !a.in_use.load(std::sync::atomic::Ordering::SeqCst)
    });
    let cfg = IdentityConfig {
        resolvers: args.resolvers,
        publish,
        kdf_salt_base64: prior.kdf_salt_base64,
        // Carried over deliberately: this is a full-config rewrite, and
        // dropping the verifier here would silently un-protect the
        // identity on the next unlock every time publish settings are
        // saved.
        verifier_spk_hex: prior.verifier_spk_hex,
        claim_via,
        // Carried over for the same reason: saving settings must not make
        // a computer that is not in use start writing. Only "Use it here"
        // clears it. A refusal seen in memory but not yet on disk counts.
        not_in_use_here: prior.not_in_use_here || gate_closed_in_memory,
    };
    if fresh_key && let Some(client) = active_client.as_ref() {
        // Prekeys from before may also be on the computer that was in use;
        // they keep opening old messages and are never published again.
        client.start_new_activation()?;
    }
    state
        .save_identity_config(&username, &cfg)
        .map_err(CommandError::from)?;

    // The active client holds writer/reader behind Arc<dyn …> and we
    // can't swap them at runtime, so drop it and let the UI re-prompt
    // for the passphrase before the next unlock.
    let mut guard = state.active.write().await;
    if let Some(active) = guard.as_ref()
        && active.username == username
    {
        *guard = None;
    }
    drop(guard);

    let view = IdentityConfigView {
        username: username.clone(),
        publish: cfg.publish.map(|p| PublishConfigView {
            zone: p.zone,
            server: p.server,
            tsig_key_name: p.tsig_key_name,
            tsig_algorithm: p.tsig_algorithm,
            tsig_secret_path: p.tsig_secret_path.to_string_lossy().into_owned(),
            endpoint: p.endpoint,
        }),
        resolvers: cfg.resolvers.unwrap_or_default(),
        claim_via: cfg.claim_via.unwrap_or_default(),
    };
    Ok(view)
}

/// Check whether the active identity has a discoverable record in DNS.
///
/// `Ok` → `Published`, `NoRecordFound` → `NotPublished`, anything else
/// → `Unknown(reason)`. The UI distinguishes NXDOMAIN from transport
/// failure so it only hides the Publish button on the former.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PublishedStatus {
    /// Record is live in DNS.
    Published,
    /// Record is not (yet) in DNS, or has been retracted.
    NotPublished,
    /// Lookup failed for some other reason; UI keeps Publish available.
    Unknown { reason: String },
}

#[tauri::command]
pub async fn is_identity_published(state: State<'_, AppState>) -> CommandResult<PublishedStatus> {
    let guard = state.active.read().await;
    let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
    let self_addr = format!("{}@{}", active.username, active.domain);
    match active.client.fetch_identity(&self_addr).await {
        Ok(_) => Ok(PublishedStatus::Published),
        Err(dnsmesh_client::ClientError::NoRecordFound { .. }) => Ok(PublishedStatus::NotPublished),
        Err(e) => Ok(PublishedStatus::Unknown {
            reason: e.to_string(),
        }),
    }
}

/// Outcome of a background re-publish attempt driven by the desktop's
/// unlock + 24h heartbeat. The frontend treats `Failed` as a transient
/// hiccup, not a user-facing error — that's why it's an `Ok` variant
/// rather than a `CommandError`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum MaybeRepublishResult {
    /// Identity TXT was re-pushed to DNS.
    Republished,
    /// Nothing to do (no active identity, or no publish/TSIG block).
    Skipped { reason: RepublishSkipReason },
    /// The SDK call returned an error. Stored as a string so the
    /// frontend can log it without re-serializing the SDK's error enum.
    Failed { reason: String },
    /// This computer is not the one in use for the account: either it was
    /// already marked so, or the node just refused its login key. Nothing
    /// was written. The UI offers "Use it here".
    NotInUse,
}

/// Map a republish result. A refused login key, or a write the gate
/// refused, means another computer is in use; any other failure says
/// nothing about that and stays a plain failure.
fn republish_outcome(result: Result<(), dnsmesh_client::ClientError>) -> MaybeRepublishResult {
    use dnsmesh_client::ClientError;
    use dnsmesh_net::NetError;
    match result {
        Ok(()) => MaybeRepublishResult::Republished,
        Err(ClientError::Net(
            NetError::UpdateUnauthorized { .. } | NetError::NotInUseHere { .. },
        )) => MaybeRepublishResult::NotInUse,
        // The app's own wording, so a cause it knows (such as an unsigned
        // answer from the network) says what to try.
        Err(e) => MaybeRepublishResult::Failed {
            reason: CommandError::from(e).message,
        },
    }
}

/// Record on disk that this computer is not the one in use, so the next
/// unlock starts gated too. A failure to write is logged: the in-memory
/// flag already stops every write for this session.
/// Make `active` the active client. The one it replaces may have seen a
/// refusal that is not on disk yet; that is written down first.
async fn install_active(state: &AppState, active: ActiveClient) {
    record_closed_gate(state).await;
    *state.active.write().await = Some(active);
}

/// If the active client's gate is closed, write that down before the client
/// is dropped or replaced, so the next unlock starts gated too.
pub(crate) async fn record_closed_gate(state: &AppState) {
    let closed = state.active.read().await.as_ref().and_then(|a| {
        (a.publish_configured && !a.in_use.load(std::sync::atomic::Ordering::SeqCst))
            .then(|| a.username.clone())
    });
    if let Some(username) = closed {
        persist_not_in_use(state, &username);
    }
}

pub(crate) fn persist_not_in_use(state: &AppState, username: &str) {
    let result = state.load_identity_config(username).and_then(|mut cfg| {
        if cfg.not_in_use_here {
            return Ok(());
        }
        cfg.not_in_use_here = true;
        state.save_identity_config(username, &cfg)
    });
    if let Err(e) = result {
        tracing::warn!(username, error = %e, "could not record that this computer is not in use");
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepublishSkipReason {
    /// No identity is currently unlocked.
    NotInitialized,
    /// The active identity has no TSIG block configured, so there is
    /// nothing the SDK can re-publish.
    NoPublishConfig,
}

/// Best-effort re-publish of the active identity's signed DNS record.
///
/// Called by the frontend on unlock and every 24h thereafter. The SDK's
/// `publish_identity()` is idempotent — it overwrites the TXT with a
/// fresh signature and the same 86_400-second TTL — so the heartbeat
/// can fire freely without churn.
///
/// This command never returns `Err`. Background failures surface as
/// `MaybeRepublishResult::Failed { reason }` so the heartbeat loop can
/// log + retry without a blocking modal.
#[tauri::command]
pub async fn maybe_republish_identity(
    state: State<'_, AppState>,
) -> CommandResult<MaybeRepublishResult> {
    // Snapshot the Arc under the read guard, then drop the guard before
    // the (potentially slow) network publish so concurrent
    // `lock_identity` / `switch_identity` / `update_publish_config`
    // don't block waiting for a sluggish TSIG server.
    let (client, username, in_use) = {
        let guard = state.active.read().await;
        let Some(active) = guard.as_ref() else {
            return Ok(MaybeRepublishResult::Skipped {
                reason: RepublishSkipReason::NotInitialized,
            });
        };
        if !active.publish_configured {
            return Ok(MaybeRepublishResult::Skipped {
                reason: RepublishSkipReason::NoPublishConfig,
            });
        }
        (
            Arc::clone(&active.client),
            active.username.clone(),
            Arc::clone(&active.in_use),
        )
    };
    if !in_use.load(std::sync::atomic::Ordering::SeqCst) {
        persist_not_in_use(&state, &username);
        return Ok(MaybeRepublishResult::NotInUse);
    }
    // Same `advertise_v2 = true` rationale as `publish_identity` —
    // every heartbeat re-publish keeps DMPv2 capability on the wire.
    let outcome = republish_outcome(client.publish_identity(true).await);
    if matches!(outcome, MaybeRepublishResult::NotInUse) {
        persist_not_in_use(&state, &username);
    }
    Ok(outcome)
}

/// Whether the unlocked identity is in use on this computer.
#[derive(Debug, Clone, Serialize)]
pub struct HandoverStatus {
    pub in_use_here: bool,
    /// When the node stops accepting the saved login key, in Unix seconds.
    /// `None` when nothing is unlocked, there is no publish block, or the
    /// node gave no expiry.
    pub key_expires_at: Option<i64>,
}

/// Report whether this computer is the one in use for the unlocked
/// identity. `in_use_here: true` when nothing is unlocked or the account
/// has no publish block, since there is nothing to hand over then.
#[tauri::command]
pub async fn handover_status(state: State<'_, AppState>) -> CommandResult<HandoverStatus> {
    let guard = state.active.read().await;
    let in_use_here = match guard.as_ref() {
        Some(active) if active.publish_configured => {
            let here = active.in_use.load(std::sync::atomic::Ordering::SeqCst);
            if !here {
                persist_not_in_use(&state, &active.username);
            }
            here
        }
        // No working key here, but the account has a publish block and is
        // marked not in use: signed out, or the key never came across.
        // "Use it here" is still the way back.
        Some(active) => {
            let cfg = state
                .load_identity_config(&active.username)
                .map_err(CommandError::from)?;
            !(cfg.not_in_use_here && cfg.publish.is_some())
        }
        None => true,
    };
    // Read from disk so a key just renewed or re-registered shows at once.
    // A config that cannot be read says nothing about the expiry.
    let key_expires_at = guard.as_ref().and_then(|active| {
        state
            .load_identity_config(&active.username)
            .ok()
            .and_then(|cfg| cfg.publish)
            .and_then(|p| p.tsig_expires_at)
    });
    Ok(HandoverStatus {
        in_use_here,
        key_expires_at,
    })
}

/// Switch the active identity. The supplied passphrase unlocks the
/// requested identity; the previous active client is dropped.
#[derive(Debug, Clone, Deserialize)]
pub struct SwitchIdentityArgs {
    pub username: String,
    pub passphrase: String,
    /// Forwarded to [`InitOrUnlockArgs::confirm_pin_verifier`] — the
    /// Identities page unlocks pre-verifier identities through here, so
    /// it needs the same confirmation opt-in.
    #[serde(default)]
    pub confirm_pin_verifier: bool,
}

#[tauri::command]
pub async fn switch_identity(
    args: SwitchIdentityArgs,
    state: State<'_, AppState>,
) -> CommandResult<IdentityInfo> {
    init_or_unlock(
        InitOrUnlockArgs {
            username: args.username,
            passphrase: args.passphrase,
            domain: None,
            confirm_pin_verifier: args.confirm_pin_verifier,
        },
        state,
    )
    .await
}

/// Create or unlock `username` in `state` with a fixed passphrase.
#[cfg(test)]
pub(crate) async fn unlock_for_test(state: &AppState, username: &str, domain: &str) {
    unlock(
        InitOrUnlockArgs {
            username: username.into(),
            passphrase: "correct horse battery staple".into(),
            domain: Some(domain.into()),
            confirm_pin_verifier: false,
        },
        state,
    )
    .await
    .unwrap();
}

/// Unlock an identity already on disk, by key only, with the passphrase
/// [`unlock_for_test`] uses.
#[cfg(test)]
pub(crate) async fn unlock_existing_for_test(state: &AppState, username: &str) {
    unlock(
        InitOrUnlockArgs {
            username: username.into(),
            passphrase: "correct horse battery staple".into(),
            domain: None,
            confirm_pin_verifier: false,
        },
        state,
    )
    .await
    .unwrap();
}

/// Helper for tests: construct a temporary [`AppState`] backed by a
/// fresh tempdir.
#[cfg(test)]
pub(crate) fn make_test_state() -> (AppState, tempfile::TempDir) {
    let dir = tempfile::TempDir::new().unwrap();
    (AppState::new(dir.path().to_path_buf()), dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused login key means another computer is in use (or every
    /// computer was signed out). The heartbeat must say so, not report a
    /// raw transport error the user cannot act on. Every other failure
    /// stays a plain failure: it says nothing about who is in use.
    #[test]
    fn republish_on_unauthorized_reports_not_in_use() {
        use dnsmesh_client::ClientError;
        use dnsmesh_net::NetError;
        let refused = ClientError::Net(NetError::UpdateUnauthorized {
            name: "id-x.mesh.local".into(),
            server: "192.0.2.1:53".into(),
            detail: "unusable reply over UDP".into(),
        });
        assert!(matches!(
            republish_outcome(Err(refused)),
            MaybeRepublishResult::NotInUse
        ));
        let gated = ClientError::Net(NetError::NotInUseHere {
            name: "id-x.mesh.local".into(),
        });
        assert!(matches!(
            republish_outcome(Err(gated)),
            MaybeRepublishResult::NotInUse
        ));
        // An unsigned answer came from the network, not the node: it says
        // nothing about who is in use, and the reason says what to try.
        let unsigned = ClientError::Net(NetError::UpdateUnsigned {
            name: "id-x.mesh.local".into(),
            server: "192.0.2.1:53".into(),
            detail: "UDP: missing tsig; TCP: missing tsig".into(),
        });
        match republish_outcome(Err(unsigned)) {
            MaybeRepublishResult::Failed { reason } => {
                assert!(reason.contains("VPN"), "{reason}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        let servfail = ClientError::Net(NetError::UpdateRejected {
            name: "id-x.mesh.local".into(),
            server: "192.0.2.1:53".into(),
            rcode: "SERVFAIL".into(),
        });
        assert!(matches!(
            republish_outcome(Err(servfail)),
            MaybeRepublishResult::Failed { .. }
        ));
        assert!(matches!(
            republish_outcome(Ok(())),
            MaybeRepublishResult::Republished
        ));
    }

    /// A save of the same key keeps its expiry, a save naming a different
    /// key or zone does not, a freshly minted key never inherits one, and
    /// only a freshly minted key brings its own.
    #[test]
    fn a_save_keeps_the_expiry_of_the_same_key_only() {
        let mut prior = publish_for("Mesh.Example", None);
        prior.tsig_expires_at = Some(1_900_000_000);
        let same = carry_over(publish_for("mesh.example", None), Some(&prior), false);
        assert_eq!(same.tsig_expires_at, Some(1_900_000_000));

        let mut other_key = publish_for("mesh.example", None);
        other_key.tsig_key_name = "k2".into();
        assert_eq!(
            carry_over(other_key, Some(&prior), false).tsig_expires_at,
            None
        );
        assert_eq!(
            carry_over(publish_for("other.example", None), Some(&prior), false).tsig_expires_at,
            None
        );
        assert_eq!(
            carry_over(publish_for("mesh.example", None), Some(&prior), true).tsig_expires_at,
            None,
            "a new key does not inherit the old expiry"
        );
        // Without a fresh secret an expiry sent with the save is ignored:
        // the same key keeps its saved one, another key gets none.
        let mut named = publish_for("mesh.example", None);
        named.tsig_expires_at = Some(1_800_000_000);
        assert_eq!(
            carry_over(named, Some(&prior), false).tsig_expires_at,
            Some(1_900_000_000)
        );
        let mut named_other = publish_for("mesh.example", None);
        named_other.tsig_key_name = "k2".into();
        named_other.tsig_expires_at = Some(1_900_000_000);
        assert_eq!(
            carry_over(named_other, Some(&prior), false).tsig_expires_at,
            None
        );
        // A fresh secret keeps the expiry the node gave it.
        let mut fresh = publish_for("mesh.example", None);
        fresh.tsig_expires_at = Some(1_800_000_000);
        assert_eq!(
            carry_over(fresh, Some(&prior), true).tsig_expires_at,
            Some(1_800_000_000)
        );
    }

    fn publish_for(zone: &str, endpoint: Option<&str>) -> PublishConfig {
        PublishConfig {
            zone: zone.into(),
            server: "192.0.2.1:53".into(),
            tsig_key_name: "k".into(),
            tsig_algorithm: "hmac-sha256".into(),
            tsig_secret_path: "tsig.key".into(),
            endpoint: endpoint.map(str::to_string),
            tsig_expires_at: None,
        }
    }

    #[test]
    fn endpoint_is_cleaned_and_checked() {
        assert_eq!(
            clean_endpoint(Some(" https://node.example.com/ ")).unwrap(),
            Some("https://node.example.com".to_string())
        );
        assert_eq!(clean_endpoint(Some("  ")).unwrap(), None);
        assert_eq!(clean_endpoint(None).unwrap(), None);
        assert_eq!(
            clean_endpoint(Some("node.example.com")).unwrap_err().kind,
            "validation"
        );
        for bare in ["https://", "http:///", "https:///evil", "https://?"] {
            assert_eq!(
                clean_endpoint(Some(bare)).unwrap_err().message,
                "publish.endpoint must name a host",
                "{bare}"
            );
        }
        for bad in [
            "https://node.example.com/?x=1",
            "https://node.example.com#frag",
            "https://\\evil.example",
            "https://user@host.example",
        ] {
            assert_eq!(
                clean_endpoint(Some(bad)).unwrap_err().kind,
                "validation",
                "{bad}"
            );
        }
    }

    #[test]
    fn a_save_without_endpoint_keeps_the_saved_one_for_the_same_zone() {
        let prior = publish_for("Mesh.Example", Some("https://node.example.com"));
        let mut same = publish_for("mesh.example", None);
        carry_endpoint(&mut same, Some(&prior));
        assert_eq!(same.endpoint.as_deref(), Some("https://node.example.com"));

        let mut other = publish_for("other.example", None);
        carry_endpoint(&mut other, Some(&prior));
        assert_eq!(other.endpoint, None);

        let mut given = publish_for("mesh.example", Some("https://new.example.com"));
        carry_endpoint(&mut given, Some(&prior));
        assert_eq!(given.endpoint.as_deref(), Some("https://new.example.com"));
    }

    fn index_of(entries: &[(&str, &str, Option<&str>)]) -> IdentityIndex {
        IdentityIndex {
            active: None,
            identities: entries
                .iter()
                .map(|(k, d, n)| IdentityIndexEntry {
                    username: k.to_string(),
                    domain: d.to_string(),
                    name: n.map(str::to_string),
                })
                .collect(),
        }
    }

    fn target(key: &str, name: &str, domain: &str) -> Target {
        Target {
            key: key.into(),
            name: name.into(),
            domain: domain.into(),
        }
    }

    #[test]
    fn same_name_on_another_node_is_a_new_identity() {
        let idx = index_of(&[("alkamod", "dmp.dnsmesh.io", None)]);
        assert_eq!(
            resolve_target(&idx, "alkamod", Some("dmp.dnsmesh.pro")).unwrap(),
            target("alkamod@dmp.dnsmesh.pro", "alkamod", "dmp.dnsmesh.pro"),
        );
    }

    #[test]
    fn same_name_same_node_reopens_it() {
        let idx = index_of(&[
            ("alkamod", "dmp.dnsmesh.io", None),
            (
                "alkamod@dmp.dnsmesh.pro",
                "dmp.dnsmesh.pro",
                Some("alkamod"),
            ),
        ]);
        assert_eq!(
            resolve_target(&idx, "alkamod", Some("dmp.dnsmesh.io")).unwrap(),
            target("alkamod", "alkamod", "dmp.dnsmesh.io"),
        );
        assert_eq!(
            resolve_target(&idx, "alkamod", Some(" dmp.dnsmesh.pro ")).unwrap(),
            target("alkamod@dmp.dnsmesh.pro", "alkamod", "dmp.dnsmesh.pro"),
        );
    }

    #[test]
    fn unlock_by_key_carries_the_network_name() {
        let idx = index_of(&[
            ("alkamod", "dmp.dnsmesh.io", None),
            (
                "alkamod@dmp.dnsmesh.pro",
                "dmp.dnsmesh.pro",
                Some("alkamod"),
            ),
        ]);
        assert_eq!(
            resolve_target(&idx, "alkamod@dmp.dnsmesh.pro", None).unwrap(),
            target("alkamod@dmp.dnsmesh.pro", "alkamod", "dmp.dnsmesh.pro"),
        );
        assert_eq!(
            resolve_target(&idx, "alkamod", None).unwrap(),
            target("alkamod", "alkamod", "dmp.dnsmesh.io"),
        );
    }

    #[test]
    fn a_renamed_import_does_not_take_a_new_name() {
        // alice imported under the local key alice2.
        let idx = index_of(&[("alice2", "z.example", Some("alice"))]);
        assert_eq!(
            resolve_target(&idx, "alice2", Some("z.example")).unwrap(),
            target("alice2@z.example", "alice2", "z.example"),
        );
        assert_eq!(
            resolve_target(&idx, "alice", Some("z.example")).unwrap(),
            target("alice2", "alice", "z.example"),
        );
    }

    #[test]
    fn a_key_with_the_wrong_zone_is_refused_not_created() {
        let idx = index_of(&[
            ("alkamod", "dmp.dnsmesh.io", None),
            (
                "alkamod@dmp.dnsmesh.pro",
                "dmp.dnsmesh.pro",
                Some("alkamod"),
            ),
        ]);
        let err =
            resolve_target(&idx, "alkamod@dmp.dnsmesh.pro", Some("dmp.dnsmesh.io")).unwrap_err();
        assert_eq!(
            err.message,
            "identity alkamod@dmp.dnsmesh.pro is registered under domain dmp.dnsmesh.pro \
             but dmp.dnsmesh.io was supplied"
        );
        let err = resolve_target(&idx, "bob@dmp.dnsmesh.io", Some("dmp.dnsmesh.io")).unwrap_err();
        assert_eq!(err.message, "a name cannot contain '@'");
    }

    #[test]
    fn zone_case_does_not_make_a_new_identity() {
        let idx = index_of(&[("alkamod", "dmp.dnsmesh.io", None)]);
        assert_eq!(
            resolve_target(&idx, "alkamod", Some("DMP.dnsmesh.IO")).unwrap(),
            target("alkamod", "alkamod", "dmp.dnsmesh.io"),
        );
    }

    #[test]
    fn key_with_its_own_zone_reopens_it() {
        let idx = index_of(&[
            ("alkamod", "dmp.dnsmesh.io", None),
            (
                "alkamod@dmp.dnsmesh.pro",
                "dmp.dnsmesh.pro",
                Some("alkamod"),
            ),
        ]);
        assert_eq!(
            resolve_target(&idx, "alkamod@dmp.dnsmesh.pro", Some("dmp.dnsmesh.pro")).unwrap(),
            target("alkamod@dmp.dnsmesh.pro", "alkamod", "dmp.dnsmesh.pro"),
        );
    }

    #[test]
    fn new_name_keeps_its_name_as_key() {
        let idx = index_of(&[("alkamod", "dmp.dnsmesh.io", None)]);
        assert_eq!(
            resolve_target(&idx, "bob", Some("dmp.dnsmesh.io")).unwrap(),
            target("bob", "bob", "dmp.dnsmesh.io"),
        );
    }

    #[test]
    fn unknown_key_without_zone_is_refused() {
        let idx = index_of(&[("alkamod", "dmp.dnsmesh.io", None)]);
        let err = resolve_target(&idx, "bob", None).unwrap_err();
        assert_eq!(err.kind, "validation");
        let err = resolve_target(&idx, "bob", Some("  ")).unwrap_err();
        assert_eq!(err.kind, "validation");
    }

    fn create(username: &str, domain: &str) -> InitOrUnlockArgs {
        InitOrUnlockArgs {
            username: username.into(),
            passphrase: "correct horse battery staple".into(),
            domain: Some(domain.into()),
            confirm_pin_verifier: false,
        }
    }

    #[tokio::test]
    async fn second_identity_with_a_taken_name_publishes_that_name() {
        let (state, _dir) = make_test_state();
        unlock(create("alkamod", "dmp.dnsmesh.io"), &state)
            .await
            .unwrap();

        let info = unlock(create("alkamod", "dmp.dnsmesh.pro"), &state)
            .await
            .unwrap();
        assert_eq!(info.username, "alkamod@dmp.dnsmesh.pro");
        assert_eq!(info.name, "alkamod");
        assert_eq!(info.domain, "dmp.dnsmesh.pro");
        {
            let guard = state.active.read().await;
            let active = guard.as_ref().unwrap();
            assert_eq!(active.client.username(), "alkamod");
            assert_eq!(active.client.domain(), "dmp.dnsmesh.pro");
        }
        assert!(state.identity_dir("alkamod@dmp.dnsmesh.pro").is_dir());

        let idx = state.load_index().unwrap();
        let keys: Vec<&str> = idx.identities.iter().map(|e| e.username.as_str()).collect();
        assert_eq!(keys, vec!["alkamod", "alkamod@dmp.dnsmesh.pro"]);
        assert_eq!(idx.active.as_deref(), Some("alkamod@dmp.dnsmesh.pro"));

        // Reopening the first by its key still gets the first.
        let mut again = create("alkamod", "dmp.dnsmesh.io");
        again.domain = None;
        let first = unlock(again, &state).await.unwrap();
        assert_eq!(
            (
                first.username.as_str(),
                first.name.as_str(),
                first.domain.as_str()
            ),
            ("alkamod", "alkamod", "dmp.dnsmesh.io"),
        );
    }

    #[test]
    fn index_entry_without_name_round_trips_unchanged() {
        let yaml = "identities:\n- username: alkamod\n  domain: dmp.dnsmesh.io\n";
        let idx: IdentityIndex = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(idx.identities[0].network_name(), "alkamod");
        let out = serde_yaml::to_string(&idx).unwrap();
        assert!(
            !out.lines().any(|l| l.trim_start().starts_with("name:")),
            "{out}"
        );
    }

    fn dummy_index_entry(state: &AppState, username: &str, domain: &str) {
        let mut idx = state.load_index().unwrap();
        idx.identities.push(IdentityIndexEntry {
            username: username.to_string(),
            domain: domain.to_string(),
            name: None,
        });
        state.save_index(&idx).unwrap();
    }

    #[test]
    fn list_identities_uses_on_disk_index() {
        let (state, _dir) = make_test_state();
        dummy_index_entry(&state, "alice", "mesh.local");
        dummy_index_entry(&state, "bob", "mesh.local");
        let mut idx = state.load_index().unwrap();
        idx.active = Some("bob".into());
        state.save_index(&idx).unwrap();

        // Read directly via load_index since we can't easily make a
        // tauri::State in unit tests; the command is a thin wrapper.
        let loaded = state.load_index().unwrap();
        assert_eq!(loaded.identities.len(), 2);
        assert_eq!(loaded.active.as_deref(), Some("bob"));
    }

    /// Two distinct 32-byte hex pubkeys — stand-ins for the identities
    /// two different passphrases would derive.
    const SPK_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SPK_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn ct_eq_matches_plain_equality() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(ct_eq(b"", b""));
    }

    /// The reported bug: re-opening an existing identity with the wrong
    /// passphrase must fail rather than derive a second identity.
    #[test]
    fn stored_verifier_rejects_a_different_derived_key() {
        assert_eq!(
            decide_verifier(Some(SPK_A), SPK_B, true, false),
            VerifierDecision::WrongPassphrase,
        );
    }

    /// `confirm_pin_verifier` must not be usable to bypass a verifier
    /// that is already pinned — it only ever applies to legacy pinning.
    #[test]
    fn confirmation_flag_cannot_override_a_stored_verifier() {
        assert_eq!(
            decide_verifier(Some(SPK_A), SPK_B, true, true),
            VerifierDecision::WrongPassphrase,
        );
    }

    #[test]
    fn stored_verifier_accepts_the_matching_key_without_rewriting() {
        assert_eq!(
            decide_verifier(Some(SPK_A), SPK_A, true, false),
            VerifierDecision::Accept { pin: None },
        );
    }

    /// Brand-new identity: the passphrase defines it, so pin immediately
    /// and without a confirmation prompt.
    #[test]
    fn fresh_identity_pins_verifier_unprompted() {
        assert_eq!(
            decide_verifier(None, SPK_A, false, false),
            VerifierDecision::Accept {
                pin: Some(SPK_A.to_string())
            },
        );
    }

    /// Pre-verifier identity: refuse to guess which passphrase is right.
    /// Pinning a typo here would be permanent and would let the unlock
    /// heartbeat republish under the wrong keypair.
    #[test]
    fn legacy_identity_requires_confirmation_before_pinning() {
        assert_eq!(
            decide_verifier(None, SPK_A, true, false),
            VerifierDecision::NeedsConfirmation,
        );
        assert_eq!(
            decide_verifier(None, SPK_A, true, true),
            VerifierDecision::Accept {
                pin: Some(SPK_A.to_string())
            },
        );
    }

    /// Saving publish settings rewrites the whole config; the verifier
    /// has to survive that or every settings save would silently
    /// un-protect the identity.
    #[test]
    fn publish_config_rewrite_preserves_verifier() {
        let (state, _dir) = make_test_state();
        std::fs::create_dir_all(state.identity_dir("alice")).unwrap();
        let mut cfg = state.load_identity_config("alice").unwrap();
        cfg.verifier_spk_hex = Some(SPK_A.to_string());
        state.save_identity_config("alice", &cfg).unwrap();

        let reloaded = state.load_identity_config("alice").unwrap();
        assert_eq!(reloaded.verifier_spk_hex.as_deref(), Some(SPK_A));
    }

    /// Locks the wire shape of [`MaybeRepublishResult`]; the frontend
    /// switches on `action` to decide whether to log, retry, or stay
    /// silent.
    #[test]
    fn maybe_republish_result_serializes_with_action_tag() {
        let republished = MaybeRepublishResult::Republished;
        assert_eq!(
            serde_json::to_string(&republished).unwrap(),
            "{\"action\":\"republished\"}",
        );

        let skipped_no_config = MaybeRepublishResult::Skipped {
            reason: RepublishSkipReason::NoPublishConfig,
        };
        let s = serde_json::to_string(&skipped_no_config).unwrap();
        assert!(s.contains("\"action\":\"skipped\""), "got {s}");
        assert!(s.contains("\"reason\":\"no_publish_config\""), "got {s}");

        let skipped_not_init = MaybeRepublishResult::Skipped {
            reason: RepublishSkipReason::NotInitialized,
        };
        let s = serde_json::to_string(&skipped_not_init).unwrap();
        assert!(s.contains("\"reason\":\"not_initialized\""), "got {s}");

        let failed = MaybeRepublishResult::Failed {
            reason: "writer rejected RRset".into(),
        };
        let s = serde_json::to_string(&failed).unwrap();
        assert!(s.contains("\"action\":\"failed\""), "got {s}");
        assert!(
            s.contains("\"reason\":\"writer rejected RRset\""),
            "got {s}"
        );
    }

    /// Locks the wire shape of [`PublishedStatus`]; the UI switches on
    /// `status` to decide between the Publish button and the badge.
    #[test]
    fn published_status_serializes_with_status_tag() {
        let cases = [
            (PublishedStatus::Published, "{\"status\":\"published\"}"),
            (
                PublishedStatus::NotPublished,
                "{\"status\":\"not_published\"}",
            ),
        ];
        for (value, expected) in cases {
            assert_eq!(serde_json::to_string(&value).unwrap(), expected);
        }
        let unknown = PublishedStatus::Unknown {
            reason: "transport timeout".into(),
        };
        let s = serde_json::to_string(&unknown).unwrap();
        assert!(s.contains("\"status\":\"unknown\""), "got {s}");
        assert!(s.contains("\"reason\":\"transport timeout\""), "got {s}");
    }

    /// Mirrors `lock_identity`'s on-disk side-effect without spinning
    /// up `tauri::State`.
    #[test]
    fn lock_clears_index_active_flag() {
        let (state, _dir) = make_test_state();
        dummy_index_entry(&state, "alice", "mesh.local");
        let mut idx = state.load_index().unwrap();
        idx.active = Some("alice".into());
        state.save_index(&idx).unwrap();

        // Simulate the on-disk side-effect of `lock_identity`.
        let mut idx = state.load_index().unwrap();
        idx.active = None;
        state.save_index(&idx).unwrap();

        let loaded = state.load_index().unwrap();
        let summaries: Vec<IdentitySummary> = loaded
            .identities
            .iter()
            .map(|entry| IdentitySummary {
                username: entry.username.clone(),
                name: entry.network_name().to_string(),
                domain: entry.domain.clone(),
                is_active: Some(entry.username.as_str()) == loaded.active.as_deref(),
            })
            .collect();
        assert!(summaries.iter().all(|s| !s.is_active));
    }

    /// Fresh identity (no sqlite file yet, no claim_via key in config)
    /// should be seeded with the federation defaults minus its own
    /// zone, persisted to disk so the next unlock sees the same list.
    #[test]
    fn ensure_default_claim_via_seeds_fresh_identity() {
        let (state, _dir) = make_test_state();
        let username = "alice";
        std::fs::create_dir_all(state.identity_dir(username)).unwrap();
        let mut cfg = IdentityConfig::default();
        assert!(cfg.claim_via.is_none());

        ensure_default_claim_via(&mut cfg, &state, username, "dmp.dnsmesh.io").unwrap();

        let zones = cfg.claim_via.as_ref().expect("claim_via must be populated");
        assert_eq!(
            zones,
            &vec!["dmp.dnsmesh.de".to_string(), "dmp.dnsmesh.pro".to_string()]
        );
        let reloaded = state.load_identity_config(username).unwrap();
        assert_eq!(
            reloaded.claim_via.as_deref(),
            Some(zones.as_slice()),
            "fresh-identity default must round-trip through config.yaml",
        );
    }

    /// Own domain not in the federation default list leaves the list
    /// intact (no spurious filtering).
    #[test]
    fn ensure_default_claim_via_self_hosted_zone_keeps_full_list() {
        let (state, _dir) = make_test_state();
        let username = "alice";
        std::fs::create_dir_all(state.identity_dir(username)).unwrap();
        let mut cfg = IdentityConfig::default();

        ensure_default_claim_via(&mut cfg, &state, username, "my.example.com").unwrap();

        let zones = cfg.claim_via.as_ref().unwrap();
        assert_eq!(zones.len(), DEFAULT_CLAIM_VIA_ZONES.len());
        for z in DEFAULT_CLAIM_VIA_ZONES {
            assert!(zones.iter().any(|s| s == z), "missing zone {z}");
        }
    }

    /// A claim_via value already set by the user (even an explicit
    /// empty list) is a deliberate choice — never overwrite it.
    #[test]
    fn ensure_default_claim_via_respects_existing_value() {
        let (state, _dir) = make_test_state();
        let username = "alice";
        std::fs::create_dir_all(state.identity_dir(username)).unwrap();

        for prior in [vec![], vec!["custom.zone.example".to_string()]] {
            let mut cfg = IdentityConfig {
                claim_via: Some(prior.clone()),
                ..IdentityConfig::default()
            };
            ensure_default_claim_via(&mut cfg, &state, username, "dmp.dnsmesh.io").unwrap();
            assert_eq!(
                cfg.claim_via.as_ref().unwrap(),
                &prior,
                "existing claim_via must not be overwritten",
            );
        }
    }

    /// Identity with an existing sqlite file is a pre-default-shipping
    /// user. Don't backfill — they may have removed the value on
    /// purpose, and silently re-seeding from one app version to the
    /// next would surprise them.
    #[test]
    fn ensure_default_claim_via_skips_existing_identities() {
        let (state, _dir) = make_test_state();
        let username = "alice";
        std::fs::create_dir_all(state.identity_dir(username)).unwrap();
        // Touch the sqlite path so the existence check trips.
        std::fs::write(state.identity_db_path(username), b"").unwrap();
        let mut cfg = IdentityConfig::default();

        ensure_default_claim_via(&mut cfg, &state, username, "dmp.dnsmesh.io").unwrap();

        assert!(
            cfg.claim_via.is_none(),
            "existing identity must not get a backfilled claim_via",
        );
    }
}
