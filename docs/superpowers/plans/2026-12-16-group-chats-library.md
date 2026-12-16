# Group Chats Library Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** dnsmesh-rs can create, change, join, leave and send to groups of up to 20 people.

**Architecture:** A group copy is a normal message whose encrypted header also carries a group tag. Every group action only changes the local database and marks who has to hear about it. One call, `sync_groups`, does all the sending, so nothing on the network sits between opening a message and storing it.

**Tech Stack:** Rust, rusqlite with refinery migrations, tokio.

**Spec:** `docs/superpowers/specs/2026-12-16-group-chats-design.md`

The app gets its own plan once this has been tried on real nodes.

## Global Constraints

- At most 20 people in a group, with the owner.
- Group copies and lists wait 85,800 seconds (`MAX_MESSAGE_TTL_SECONDS`).
- Group writes stay under 40 a second, and each is tried 3 times.
- Held messages: 24 hours. List repeated once a day for 7 days. `ask` at most once an hour.
- Header limit stays 256 bytes. Too long is an error, never a copy without the tag.
- One-to-one messages keep their exact bytes on the wire.
- No server change. Nothing published may contain the group id, the group name or another member's address.
- `cargo fmt --all --check`, clippy with `-D warnings` and `cargo test --workspace --all-features` pass on alkapro.

## Review Focus

- Two people leave, or the owner changes the list, in the same minute: versions must only go up and nobody comes back by accident (Task 4).
- The same list or message arrives twice, through the mailbox and a claim: one result (Task 4, Task 6).
- The app closes halfway through a sync: what was not sent is still marked and goes out next time (Task 5).
- A member's server is down: the others still get their copy, and the sync does not repeat the failing one every minute (Task 5).
- A group name with emoji, spaces only, or longer than 64 characters (Task 1).

## Change 1: member lists

### Task 1: Group tag and list format

**Files:** create `crates/dnsmesh-core/src/group.rs`; modify `crates/dnsmesh-core/src/{envelope,lib}.rs`.

**Produces:**
```rust
pub const MAX_GROUP_MEMBERS: usize = 20;
pub const MAX_GROUP_NAME_CHARS: usize = 64;
pub enum GroupKind { Message, List, Ack, Ask, Leave }           // "msg" "list" "ack" "ask" "leave"
pub struct GroupTag { pub group_id: [u8; 16], pub kind: GroupKind, pub version: u64, pub message_id: [u8; 16] }
pub struct ListedMember { pub address: String, pub x25519_pk: [u8; 32], pub ed25519_spk: [u8; 32], pub since: u64 }
pub struct MemberList { pub nonce: [u8; 16], pub name: String, pub members: Vec<ListedMember> }   // empty = closed
pub fn group_id(owner_spk: &[u8; 32], nonce: &[u8; 16]) -> [u8; 16];   // first 16 bytes of SHA-256("dnsmesh-group-v1" || spk || nonce)
pub fn clean_group_name(name: &str) -> Option<String>;                 // trimmed; None if empty, too long or with control characters
impl MemberList { pub fn to_bytes(&self) -> Option<Vec<u8>>; pub fn from_bytes(b: &[u8]) -> Option<Self>; }
// envelope.rs
pub struct Opened { pub body: Vec<u8>, pub from: Option<String>, pub group: GroupField }
pub enum GroupField { None, Invalid, Tag(GroupTag) }
pub fn encode_group(body: &[u8], sender_addr: &str, tag: &GroupTag) -> Option<Vec<u8>>;
pub fn open(plaintext: &[u8]) -> Opened;      // `decode` becomes a wrapper around it
```
Header keys: `from`, `g`, `gk`, `gm`, `gv`; ids in base64url without padding. List bytes: `1`, nonce, name length (u8) and name, count (u8), then per member both keys, `since` (u64, big-endian), address length (u8) and address. `from_bytes` refuses anything left over, more than 20, duplicate addresses or signing keys, and addresses that are not canonical.

- [ ] Tests first: tag round trip for every kind; a header with a bad `g`, `gk`, `gm` or `gv` opens as `Invalid`, and one without any as `None`; a sender address that makes the header longer than 256 bytes gives `None`; `encode` bytes are unchanged; list round trip with 20 members and with 0; every truncation of a list is refused; 21 members, duplicate key, duplicate address, uppercase address refused; names `"  Ana 🎉 "` to `"Ana 🎉"`, `"   "`, 65 characters and `"a\nb"` refused; different owner key gives a different id.
- [ ] Run, see them fail, implement, see them pass, commit.

### Task 2: Storage

**Files:** create `crates/dnsmesh-storage/src/groups.rs`, `migrations/V6__groups.sql`; modify `lib.rs`.

Tables: `groups` (group_id, nonce, name, owner_spk, version, state, changed_at, ack_due, wanted_version, last_ask_at), `group_members` (group_id, address, x25519_pk, ed25519_spk, since, position, left, removed, acked_version, added_at, notice_due, last_try_at; key group_id + ed25519_spk), `group_held` (group_id, sender_spk, message_id, version, payload, sent_at, expires_at; key on the first three), `group_seen` (group_id, sender_spk, message_id, expires_at; same key).

**Produces:** `GroupStore` with `get`, `list`, `members`, `save(&GroupRow, &[MemberRow])` in one transaction, `delete`, `hold`, `take_held(group_id, spk)`, `drop_held(group_id)`, `mark_seen` (false when already seen), `cleanup_expired`. States: `Invited`, `Joined`, `Left`, `Ignored`, `Closed`.

- [ ] Tests first: save and reload everything; save replaces the members; `mark_seen` true then false; at most 500 held messages, the newest refused; expired rows go; a V5 database opens and gets the tables. Then implement and commit.

### Task 3: Paced writer

**Files:** create `crates/dnsmesh-client/src/paced.rs`; `publish_message` takes the writer and an already wrapped plaintext.

**Produces:** `PacedWriter::new(inner: Arc<dyn DnsRecordWriter>) -> Self`, implementing `DnsRecordWriter`. One write starts every 26 ms. An `Err` is tried again after 500 ms and 1 s.

- [ ] Tests first, with tokio's paused clock: 100 writes take at least 2.5 s; a writer that fails twice succeeds; one that always fails gives its error after 3 tries; a bucket of 200 filled at 50 a second drops none of 800 writes from four tasks. Then implement and commit.

### Task 4: Group rules

**Files:** create `crates/dnsmesh-client/src/groups.rs`; modify `receive.rs`, `claim.rs`, `client.rs`, `lib.rs`, `error.rs`.

**Produces:**
```rust
pub struct Group { pub id: [u8; 16], pub name: String, pub state: GroupState, pub owned: bool, pub owner: String, pub version: u64, pub members: Vec<GroupMember> }
pub struct GroupMember { pub address: String, pub ed25519_spk: [u8; 32], pub is_owner: bool, pub is_me: bool, pub joined: Option<bool>, pub added_at: u64, pub left: bool, pub key_conflict: bool, pub blocked: bool }
impl DmpClient {
  pub fn groups(&self) -> Result<Vec<Group>, ClientError>;               // Ignored ones are left out
  pub fn create_group(&self, name: &str, contacts: &[&str]) -> Result<Group, ClientError>;
  pub fn add_group_members(&self, id: &[u8; 16], contacts: &[&str]) -> Result<Group, ClientError>;
  pub fn remove_group_member(&self, id: &[u8; 16], address: &str) -> Result<Group, ClientError>;
  pub fn rename_group(&self, id: &[u8; 16], name: &str) -> Result<Group, ClientError>;
  pub fn close_group(&self, id: &[u8; 16]) -> Result<(), ClientError>;
  pub fn join_group(&self, id: &[u8; 16]) -> Result<Vec<InboxMessage>, ClientError>;   // what was held
  pub fn ignore_group(&self, id: &[u8; 16]) -> Result<(), ClientError>;
  pub fn leave_group(&self, id: &[u8; 16]) -> Result<(), ClientError>;
}
pub(crate) enum Opened { Done(Vec<InboxMessage>), Later }   // Later: owner address not verified yet, try at the next check
```
New error: `ClientError::Group(String)` with a sentence for the user.

`joined` is known only to the owner. Both receive loops hand a tagged message to one function, which only touches the database. `Later` leaves the message unseen. A stranger's private message goes to Requests when there are no contacts but at least one joined group. A blocked person is still heard when they own a group we joined, or are in one we own, but only for lists, `ack`, `ask` and `leave`.

- [ ] Tests first, over the in-memory store with three clients: a contact's group is joined at once; a stranger's waits, also with no contacts, and joining answers; a list whose owner address cannot be verified is tried again and then works; a list signed by another member is ignored; an older list is ignored; a missed change is asked for and arrives; the same list through mailbox and claim counts once; a removed member's group closes and they never get the new list; someone who left is not pulled back by an old list, and being added again is a new invite; two leaves in one check both count; a member with other keys than our contact is marked; a blocked owner's list is read; only the owner can change, and cannot leave; 21st member refused. Then implement and commit.

### Task 5: `sync_groups`

**Produces:** `pub async fn sync_groups(&self, claim_via: &[&str]) -> Result<Vec<GroupFailure>, ClientError>` with `GroupFailure { group_id, address, reason }`.

It sends, four people at a time, what Task 4 marked: lists, closing lists, `ack`, `ask`, `leave`. A mark goes away only after its message was published. A failed one is tried again after 5 minutes. Claims only for someone who never answered.

- [ ] Tests first: one member's server fails and the others still get the list; dropping the future halfway and calling again reaches everyone; no second try within 5 minutes; a member who never answers gets the list again after a day and not after 7 days (move the stored times back); a member who answered does not; nothing published contains the id, the name or an address. Then implement, full suite, pull request.

## Change 2: messages

### Task 6: Sending and receiving text

**Produces:**
```rust
pub struct GroupMessage { pub group_id: [u8; 16], pub message_id: [u8; 16], pub sender: String }   // InboxMessage.group: Option<GroupMessage>
pub struct GroupSendOptions<'a> { pub ttl_seconds: u64, pub retry: Option<GroupRetry<'a>> }        // default 85,800
pub struct GroupRetry<'a> { pub message_id: [u8; 16], pub to: &'a [String] }
pub struct GroupSend { pub message_id: [u8; 16], pub copies: Vec<GroupCopy> }
pub struct GroupCopy { pub address: String, pub error: Option<String> }
pub async fn send_group_message(&self, id: &[u8; 16], text: &[u8], options: &GroupSendOptions<'_>) -> Result<GroupSend, ClientError>;
```

- [ ] Tests first: everyone gets one copy and it names the sender's address from the list; a retry after a copy had arrived shows once; a failed copy is named and only it is sent again; a message from a new member before the list is held, then shown; messages before joining show on joining, and are gone after ignoring; after leaving or removal nothing comes in; a blocked member's text is hidden; a member with conflicting keys gets no copy and is named; a message that says it is for a group but has a broken tag never shows as private; 19 copies against the limited writer from Task 3 all arrive. Then implement and commit.

### Task 7: Command line and a real group

**Files:** create `crates/dnsmesh-cli/src/commands/group.rs`, docs in `docs/guide/cli.md`.

`dnsmesh group create|list|show|add|remove|rename|close|join|ignore|leave|send`. `recv` prints the group name before the sender and runs `sync_groups` after each check.

- [ ] Parser tests, then three identities on two real nodes: create, invite, join, talk, remove, leave. Measure the writes and time for one message to the group, and a check for mail with 200 group messages waiting. Write the numbers in the pull request. Full suite, pull request.
