// Typed wrappers around `invoke()`. Routes call these instead of
// `invoke()` directly so the field names stay matched to the Rust serde
// shapes. All calls are async and may throw a `CommandError`.

import { invoke } from "@tauri-apps/api/core";
import type { OperatorCheck } from "$lib/operatorTrust";

// --- Error type -----------------------------------------------------------

// Stable discriminant on `CommandError.kind`. Mirrors the variant set in
// `dnsmesh_ffi::FfiError` plus host-only kinds raised by the Tauri shim.
export type CommandErrorKind =
  // FFI parity
  | "invalid_config"
  | "publish_unconfigured"
  | "contact_not_found"
  | "ambiguous_contact"
  | "publish_failed"
  | "group"
  | "no_record_found"
  | "verify_failed"
  | "io"
  | "internal"
  // Host-only (Tauri command shim)
  | "validation"
  | "not_initialized"
  | "config"
  | "net"
  | "sdk";

export interface CommandError {
  kind: CommandErrorKind | string;
  message: string;
  /** Variant-specific structured payload when present. */
  details?: Record<string, unknown> | null;
}

/// What to tell the user about a failed call.
export function errorText(err: unknown): string {
  if (isCommandError(err) || err instanceof Error) return err.message;
  return String(err);
}

export function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "kind" in value &&
    "message" in value
  );
}

// --- Identity -------------------------------------------------------------

export interface IdentityInfo {
  /** Local key every command takes. */
  username: string;
  /** The name others see. Differs from `username` only for a second
   *  identity using a name that is already taken on this device. */
  name: string;
  domain: string;
  user_id_hex: string;
  x25519_public_key_hex: string;
  ed25519_signing_public_key_hex: string;
  publish_configured: boolean;
}

export interface IdentitySummary {
  /** Local key every command takes. */
  username: string;
  /** The name others see. */
  name: string;
  domain: string;
  is_active: boolean;
}

// Wire shape of one persisted outgoing message. Mirrors `SentRow` in
// `$lib/stores/sent`; kept here so api.ts has no store import.
export interface SentRowDto {
  msg_id_hex: string;
  /** `user@host`; only the username on rows from older versions. */
  recipient: string;
  timestamp: number;
  plaintext_utf8: string;
  /** Set when this was written to a group. `recipient` is empty then. */
  group?: SentGroup | null;
}

export interface SentGroup {
  group_id_hex: string;
  /** Addresses whose copy did not go out. */
  not_sent_to: string[];
}

export interface InitOrUnlockArgs {
  username: string;
  passphrase: string;
  /** Required only on first creation. */
  domain?: string;
  /**
   * Record a passphrase verifier for an identity created before
   * verification shipped. Only consulted when the identity exists on disk
   * and has no verifier yet; it cannot override one already pinned.
   */
  confirm_pin_verifier?: boolean;
}

export interface RefreshPrekeysArgs {
  count?: number;
  ttl_seconds?: number;
}

export interface RefreshPrekeysResult {
  published: number;
}

export interface WallPolicyView {
  /** False on a node without walls. */
  available: boolean;
  posting: string;
  allowed: boolean | null;
  max_chars: number;
  daily_limit: number;
  remaining: number | null;
}

export interface WallPostView {
  id: string;
  author: string;
  origin: string;
  ts: number;
  text: string;
  mine: boolean;
}

/** The checked feed; `unchecked` rows could not be checked and are left out. */
export interface WallFeedView {
  posts: WallPostView[];
  unchecked: number;
}

export interface PublishConfigView {
  zone: string;
  server: string;
  tsig_key_name: string;
  tsig_algorithm: string;
  tsig_secret_path: string;
  /** The node's HTTP address, when saved. */
  endpoint?: string | null;
}

export interface IdentityConfigView {
  username: string;
  publish: PublishConfigView | null;
  resolvers: string[];
  /**
   * Cross-zone claim-via provider zones. Empty when the identity
   * hasn't opted into a provider.
   */
  claim_via: string[];
}

export interface UpdatePublishArgs {
  username: string;
  publish?: {
    zone: string;
    server: string;
    tsig_key_name: string;
    tsig_algorithm?: string;
    /**
     * Path to an on-disk TSIG secret file. Either this OR
     * `tsig_secret_base64` must be set; passing the base64 makes the
     * host materialise `<identity-dir>/tsig.key` (mode 0600 on Unix)
     * and use that path.
     */
    tsig_secret_path?: string;
    tsig_secret_base64?: string | null;
    /** The node's HTTP address. Left out, the saved one is kept. */
    endpoint?: string | null;
    /** When the node stops accepting the key, Unix seconds. Read only with
     * a fresh `tsig_secret_base64`; otherwise the saved expiry is kept. */
    tsig_expires_at?: number | null;
  } | null;
  resolvers?: string[] | null;
  /**
   * Claim-via provider zones. `undefined` preserves the prior value;
   * an empty array clears it.
   */
  claim_via?: string[] | null;
}

export const api = {
  version: (): Promise<string> => invoke("version"),

  // identity
  initOrUnlock: (args: InitOrUnlockArgs): Promise<IdentityInfo> =>
    invoke("init_or_unlock", { args }),
  getIdentityInfo: (): Promise<IdentityInfo | null> =>
    invoke("get_identity_info"),
  publishIdentity: (): Promise<void> => invoke("publish_identity"),
  refreshPrekeys: (args: RefreshPrekeysArgs): Promise<RefreshPrekeysResult> =>
    invoke("refresh_prekeys", { args }),
  listIdentities: (): Promise<IdentitySummary[]> => invoke("list_identities"),
  // `confirmPinVerifier` is only for identities created before passphrase
  // verification shipped: the first unlock of one fails with
  // `verifier_unpinned`, and the caller re-submits with this set once the
  // user has confirmed the passphrase is the correct one. It cannot
  // override an already-pinned verifier.
  switchIdentity: (
    username: string,
    passphrase: string,
    confirmPinVerifier = false,
  ): Promise<IdentityInfo> =>
    invoke("switch_identity", {
      args: {
        username,
        passphrase,
        confirm_pin_verifier: confirmPinVerifier,
      },
    }),
  lockIdentity: (): Promise<void> => invoke("lock_identity"),
  // Deletes an identity from this computer. Locks it first if it is open.
  deleteIdentity: (username: string): Promise<void> =>
    invoke("delete_identity", { args: { username } }),
  // Removes the open identity's own records from DNS. Messages others
  // left at its names stay.
  // Refused unless `username` is still the open identity.
  unpublishActiveIdentity: (username: string): Promise<UnpublishResult> =>
    invoke("unpublish_active_identity", { args: { username } }),
  getIdentityConfig: (username: string): Promise<IdentityConfigView> =>
    invoke("get_identity_config", { username }),
  updatePublishConfig: (args: UpdatePublishArgs): Promise<IdentityConfigView> =>
    invoke("update_publish_config", { args }),
  isIdentityPublished: (): Promise<PublishedStatus> =>
    invoke("is_identity_published"),
  identityHealth: (): Promise<IdentityHealth> => invoke("identity_health"),
  maybeRefreshPrekeys: (): Promise<AutoRefreshResult> =>
    invoke("maybe_refresh_prekeys"),
  maybeRepublishIdentity: (): Promise<MaybeRepublishResult> =>
    invoke("maybe_republish_identity"),
  // Moving the account between computers.
  handoverStatus: (): Promise<HandoverStatus> => invoke("handover_status"),
  takeOverHere: (passphrase: string): Promise<TakeOverResult> =>
    invoke("take_over_here", { passphrase }),
  signOutEverywhere: (passphrase: string): Promise<void> =>
    invoke("sign_out_everywhere", { passphrase }),

  // contacts
  listContacts: (): Promise<ContactView[]> => invoke("list_contacts"),
  addContact: (args: AddContactArgs): Promise<AddContactResult> =>
    invoke("add_contact", { args }),
  deleteContact: (address: string): Promise<DeleteContactResult> =>
    invoke("delete_contact", { args: { address } }),
  fetchIdentity: (address: string): Promise<ContactView> =>
    invoke("fetch_identity", { args: { address } }),
  fetchAndAddContact: (address: string): Promise<AddContactResult> =>
    invoke("fetch_and_add_contact", { args: { address } }),

  // messaging
  // `identity` is who the user is writing as. The backend refuses to send
  // when another identity has become active.
  sendMessage: (
    identity: string,
    recipient: string,
    plaintext: string,
    ttl_seconds: number,
    allow_long_term_key = false,
  ): Promise<SendMessageResult> =>
    invoke("send_message", {
      args: { identity, recipient, plaintext, ttl_seconds, allow_long_term_key },
    }),
  receiveMessages: (): Promise<ReceiveMessagesResult> =>
    invoke("receive_messages"),

  // public wall. `identity` is who the user is acting as.
  wallPolicy: (identity: string): Promise<WallPolicyView> =>
    invoke("wall_policy", { identity }),
  wallFeed: (identity: string): Promise<WallFeedView> =>
    invoke("wall_feed", { identity }),
  wallPost: (identity: string, text: string): Promise<WallPostView> =>
    invoke("wall_post", { identity, text }),
  wallDelete: (identity: string, id: string): Promise<void> =>
    invoke("wall_delete", { identity, id }),

  // groups. `identity` is who the user is acting as, as for `sendMessage`.
  groupsList: (identity: string): Promise<GroupView[]> =>
    invoke("groups_list", { args: { identity } }),
  groupCreate: (
    identity: string,
    name: string,
    members: string[],
  ): Promise<GroupView> =>
    invoke("group_create", { args: { identity, name, members } }),
  groupChange: (
    identity: string,
    group_id_hex: string,
    change: GroupChange,
  ): Promise<void> =>
    invoke("group_change", { args: { identity, group_id_hex, change } }),
  groupsSync: (identity: string): Promise<GroupFailure[]> =>
    invoke("groups_sync", { args: { identity } }),
  groupSend: (
    identity: string,
    group_id_hex: string,
    plaintext: string,
    ttl_seconds: number,
  ): Promise<GroupSendResult> =>
    invoke("group_send", {
      args: { identity, group_id_hex, plaintext, ttl_seconds },
    }),
  groupRetry: (
    identity: string,
    msg_id_hex: string,
    ttl_seconds: number,
  ): Promise<GroupSendResult> =>
    invoke("group_retry", { args: { identity, msg_id_hex, ttl_seconds } }),

  // nodes
  listKnownResolvers: (): Promise<ResolverInfo[]> =>
    invoke("list_known_resolvers"),
  listKnownNodes: (): Promise<KnownNodeStatus[]> =>
    invoke("list_known_nodes"),
  doctor: (): Promise<DoctorReport> => invoke("doctor"),
  discoverNodes: (zone: string): Promise<DiscoveredNode[]> =>
    invoke("discover_nodes", { zone }),
  registerTsig: (args: RegisterTsigArgs): Promise<RegisteredTsig> =>
    invoke("register_tsig", args as unknown as Record<string, unknown>),
  checkNodeOperator: (zone: string, endpoint: string): Promise<OperatorCheck> =>
    invoke("check_node_operator", { zone, endpoint }),
  effectiveResolvers: (): Promise<EffectiveResolvers> =>
    invoke("effective_resolvers"),
  refreshNetwork: (): Promise<EffectiveResolvers> => invoke("refresh_network"),

  // inbox (per-identity persistent store)
  inboxLoad: (): Promise<InboxRow[]> => invoke("inbox_load"),

  // sent log (per-identity, sealed at rest alongside the inbox)
  sentLoad: (ttlHours?: number): Promise<SentRowDto[]> =>
    invoke("sent_load", { args: { ttl_hours: ttlHours ?? null } }),
  // `username` is checked against the unlocked identity on the Rust side,
  // not inferred from it — a switch between send and persist would
  // otherwise file the row under the wrong identity.
  sentAppend: (username: string, row: SentRowDto): Promise<SentRowDto[]> =>
    invoke("sent_append", { args: { username, row } }),
  sentDelete: (
    username: string,
    msg_id_hexes: string[],
  ): Promise<SentRowDto[]> =>
    invoke("sent_delete", { args: { username, msg_id_hexes } }),
  inboxAppend: (
    messages: PersistedInboxMessage[],
  ): Promise<InboxAppendResult> =>
    invoke("inbox_append", { args: { messages } }),
  inboxMarkRead: (msg_id_hexes: string[]): Promise<void> =>
    invoke("inbox_mark_read", { args: { msg_id_hexes } }),
  inboxDelete: (msg_id_hexes: string[]): Promise<InboxDeleteResult> =>
    invoke("inbox_delete", { args: { msg_id_hexes } }),

  // intro queue (first-contact quarantine)
  introList: (): Promise<IntroView[]> => invoke("intro_list"),
  introAccept: (intro_id: number): Promise<DeliveredIntroView | null> =>
    invoke("intro_accept", { args: { intro_id } }),
  introTrust: (
    intro_id: number,
    address: string,
  ): Promise<DeliveredIntroView | null> =>
    invoke("intro_trust", { args: { intro_id, address } }),
  introBlock: (intro_id: number, note: string): Promise<IntroBlockResult> =>
    invoke("intro_block", { args: { intro_id, note } }),

  // import / backup
  importFromCli: (args: ImportFromCliArgs): Promise<ImportFromCliResult> =>
    invoke("import_from_cli", { args }),
  exportIdentityBackup: (
    args: ExportBackupArgs,
  ): Promise<ExportBackupResult> =>
    invoke("export_identity_backup", { args }),
  importIdentityBackup: (
    args: ImportBackupArgs,
  ): Promise<ImportBackupResult> =>
    invoke("import_identity_backup", { args }),
};

// --- Contacts -------------------------------------------------------------

export interface ContactView {
  username: string;
  domain: string;
  x25519_public_key_hex: string;
  ed25519_signing_public_key_hex: string;
}

export interface AddContactArgs {
  username: string;
  domain: string;
  x25519_public_key_hex: string;
  ed25519_signing_public_key_hex: string;
}

export interface AddContactResult {
  newly_added: boolean;
  contact: ContactView;
}

export interface DeleteContactResult {
  /** True iff the contact was present and removed; false if there was no
   * such contact (the backend treats it as idempotent). */
  removed: boolean;
}

// --- Messaging ------------------------------------------------------------

export type AutoRefreshResult =
  | { action: "refreshed"; published: number }
  | { action: "fresh" }
  | { action: "skipped" }
  | { action: "not_in_use" }
  | { action: "failed"; reason: string };

export interface SendMessageResult {
  msg_id_hex: string;
  /** False when it went to the recipient's long-term key, without forward secrecy. */
  forward_secret: boolean;
  /**
   * Provider zones whose claim record could not be published. Empty on a
   * fully successful send. Non-empty means the message was delivered but a
   * recipient who has not pinned you will not discover it, usually because
   * your publish credentials do not cover that zone.
   */
  undiscoverable_via?: string[];
}

export interface ReceiveMessagesResult {
  messages: InboxMessageView[];
  /** Set when some of `messages` could not be written to the inbox file. */
  save_error: string | null;
  /**
   * Set when the check could not look at some messages. They stay unread
   * and the next check tries them again.
   */
  check_error: string | null;
}

export interface InboxMessageView {
  sender_signing_pk_hex: string;
  msg_id_hex: string;
  timestamp: number;
  plaintext_utf8: string;
  plaintext_bytes: number[];
  /**
   * SPK-verified `user@host` label from the inbound DMPv2 envelope.
   * `null` when the message arrived without an envelope (v1 sender)
   * or the envelope's `from` claim failed SPK binding. UI should
   * render this when present and fall back to `sender_signing_pk_hex`
   * otherwise.
   */
  sender_label: string | null;
  /** Set when this was written to a group. */
  group: MessageGroup | null;
}

// Persisted inbox row from `<identity-dir>/inbox.jsonl`. Same payload as
// `InboxMessageView`; persisted so identity switches don't need re-decrypt.
export interface PersistedInboxMessage {
  sender_signing_pk_hex: string;
  msg_id_hex: string;
  timestamp: number;
  plaintext_utf8: string;
  plaintext_bytes: number[];
  sender_label: string | null;
  group: MessageGroup | null;
}

/** Which group a message belongs to, and who in it wrote it. */
export interface MessageGroup {
  group_id_hex: string;
  /** The same for everyone who got the message. */
  message_id_hex: string;
  /** `user@host` from the member list. */
  sender: string;
  /** That address is a contact of ours with other keys. */
  key_conflict: boolean;
}

// Inbox row + `read` flag derived from the per-identity read-state file.
export interface InboxRow extends PersistedInboxMessage {
  read: boolean;
}

export interface InboxAppendResult {
  appended: number;
  total: number;
}

// `inbox_delete` is idempotent; `removed` counts the ids that were present.
export interface InboxDeleteResult {
  removed: number;
}

// --- Groups ---------------------------------------------------------------

export interface GroupView {
  group_id_hex: string;
  name: string;
  state: "invited" | "joined" | "left" | "closed";
  /** The user runs this group. */
  owned: boolean;
  /** Address of whoever runs it. */
  owner: string;
  members: GroupMember[];
}

export interface GroupMember {
  address: string;
  signing_pk_hex: string;
  is_owner: boolean;
  is_me: boolean;
  /** Whether they answered the invite. `null` when we cannot know. */
  joined: boolean | null;
  /** Unix seconds. */
  added_at: number;
  has_left: boolean;
  key_conflict: boolean;
  blocked: boolean;
}

export type GroupChange =
  | { kind: "add"; addresses: string[] }
  | { kind: "remove"; address: string }
  | { kind: "rename"; name: string }
  | { kind: "close" | "join" | "ignore" | "leave" };

export interface GroupFailure {
  group_id_hex: string;
  address: string;
  reason: string;
}

export interface GroupSendResult {
  /** The message as it stands now. `null` when it was deleted meanwhile. */
  row: SentRowDto | null;
  /** Why the first person who did not get a copy did not. */
  reason: string | null;
}

// --- Intro queue ----------------------------------------------------------

export interface IntroView {
  intro_id: number;
  sender_spk_hex: string;
  sender_label: string | null;
  msg_id_hex: string;
  plaintext_utf8: string;
  plaintext_bytes: number[];
  received_at: number;
  expires_at: number;
}

export interface DeliveredIntroView {
  intro_id: number;
  message: PersistedInboxMessage;
}

export interface IntroBlockResult {
  removed: boolean;
}

// --- Nodes ----------------------------------------------------------------

export interface ResolverInfo {
  address: string;
  operator: string;
}

export type CheckStatus = "pass" | "warn" | "fail";

export interface CheckResult {
  name: string;
  status: CheckStatus;
  message: string;
}

export interface DoctorReport {
  checks: CheckResult[];
  overall: CheckStatus;
}

// One verified DMP operator surfaced by `discover_nodes`, built from a
// single signed heartbeat under `_dnsmesh-heartbeat.<zone>`.
export interface DiscoveredNode {
  endpoint: string;
  operator_spk_hex: string;
  version: string;
  claim_provider_zone: string;
  /** Seconds remaining before this heartbeat expires (always > 0). */
  seconds_until_stale: number;
}

// Curated DMP node + live heartbeat status. `live: null` means the node
// is down, unreachable, or failed verification; the UI uses this as the
// "OK to use" gate. `source` is `"curated"` for hard-coded entries and
// `"directory"` for ones pulled from the public directory feed.
export interface KnownNodeStatus {
  zone: string;
  operator_name: string;
  description: string;
  live: DiscoveredNode | null;
  source: "curated" | "directory" | string;
}

// Effective resolver pool. `source` is `"override"` when the identity
// config has a non-empty `resolvers:` list, else `"well_known"`.
export interface EffectiveResolvers {
  addresses: string[];
  source: "override" | "well_known" | string;
}

// Args for `register_tsig`. The passphrase signs the operator's
// challenge transiently; it is never persisted.
export interface RegisterTsigArgs {
  endpoint: string;
  subject: string;
  passphrase: string;
  /**
   * The `trust_token` of an operator check the user accepted. Without it,
   * a node the zone's remembered operator does not vouch for is refused.
   */
  trust?: string | null;
}

// Minted TSIG material from `register_tsig`. The base64 secret is
// forwarded as `tsig_secret_base64` on `update_publish_config`; the host
// then writes it to `<identity-dir>/tsig.key`.
export interface RegisteredTsig {
  key_name: string;
  algorithm: string;
  secret_base64: string;
  dns_zone: string;
  dns_server: string;
  expires_at: number | null;
  /** The node's HTTP address, to save as `publish.endpoint`. */
  endpoint: string;
}

// --- Identity publish status ---------------------------------------------

// `published` — record is live; `not_published` — NXDOMAIN-equivalent;
// `unknown` — lookup failed for any other reason. The UI keeps the
// Publish button visible on `unknown`.
export type PublishedStatus =
  | { status: "published" }
  | { status: "not_published" }
  | { status: "unknown"; reason: string };

// What other people see in DNS for the active identity. `not_published` is
// definite: another name in the zone answered. `not_found` means nothing in
// the zone answered, so it may be unpublished or unreachable. `unknown`
// means the lookup failed outright.
export type RecordHealth =
  | { status: "published"; /** Unix seconds, newest record. */ published_at: number }
  | { status: "not_published" }
  | { status: "not_found" }
  | { status: "unknown"; reason: string };

export type PrekeyHealth =
  | { status: "checked"; /** Unix seconds, one per prekey in DNS, expired ones included. */ expiries: number[] }
  | { status: "unknown"; reason: string };

export interface IdentityHealth {
  record: RecordHealth;
  prekeys: PrekeyHealth;
  record_ttl_seconds: number;
}

// Outcome of a background re-publish driven by the unlock + 24h
// heartbeat. `failed` is reported instead of thrown so the heartbeat
// loop can log + retry without surfacing a blocking modal.
export type MaybeRepublishResult =
  | { action: "republished" }
  | { action: "skipped"; reason: "not_initialized" | "no_publish_config" }
  | { action: "failed"; reason: string }
  // Another computer is in use for this account (or every computer was
  // signed out). Nothing was written.
  | { action: "not_in_use" };

// Whether the unlocked account is the one in use on this computer.
export type HandoverStatus = {
  in_use_here: boolean;
  /** When the node stops accepting this computer's login key, Unix
   * seconds; `null` when unknown. */
  key_expires_at: number | null;
};

// What "Use it here" did.
export type TakeOverResult = {
  prekeys_published: number;
  prekeys_retired: number;
};

/// What removing the open identity's records from DNS did.
export interface UnpublishResult {
  /** Names whose records of this identity are gone. */
  removed: string[];
  /** Names where a record of this identity may still be published. */
  left: string[];
}

// --- Import / backup -----------------------------------------------------

// Args for `import_from_cli`. `source_dir` defaults to `$DMP_CONFIG_HOME`
// then `$HOME/.dmp` on the host side. `override_username` is required on
// collision with an existing identity.
export interface ImportFromCliArgs {
  source_dir?: string | null;
  override_username?: string | null;
}

export interface ImportFromCliResult {
  username: string;
  domain: string;
  /** True iff a tsig.key file was carried over from the CLI dir. */
  publish_imported: boolean;
}

// Args for `export_identity_backup`. The host auto-appends
// `.dmp-backup.tar.gz` if the supplied path lacks the suffix.
export interface ExportBackupArgs {
  username: string;
  output_path: string;
  /**
   * Passphrase the archive is encrypted under — its own, not the
   * identity's. A restore happens on a machine that does not have the
   * identity yet, so the identity's key is unavailable there.
   */
  passphrase: string;
}

export interface ExportBackupResult {
  archive_path: string;
  total_bytes: number;
  /** Includes `backup-meta.json` plus every per-identity file written. */
  file_count: number;
}

// Args for `import_identity_backup`. `override_username` is required
// when the archive's username would collide with an existing identity.
export interface ImportBackupArgs {
  /** Passphrase the archive was exported under. */
  passphrase: string;
  archive_path: string;
  override_username?: string | null;
}

export interface ImportBackupResult {
  username: string;
  domain: string;
  /** Excludes `backup-meta.json`; only counts files written to disk. */
  file_count: number;
}

