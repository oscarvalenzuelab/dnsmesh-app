//! Group chats through the real commands, against an in-memory DNS store.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use dnsmesh_app_lib::commands::groups::{
    GroupChange, GroupChangeArgs, GroupCreateArgs, GroupRetryArgs, GroupSendArgs, GroupView,
    GroupsArgs, group_change, group_create, group_retry, group_send, groups_list, groups_sync,
};
use dnsmesh_app_lib::commands::identity::{InitOrUnlockArgs, init_or_unlock, lock_identity};
use dnsmesh_app_lib::commands::inbox::inbox_load;
use dnsmesh_app_lib::commands::messaging::receive_messages;
use dnsmesh_app_lib::commands::sent::{SentLoadArgs, SentRow, sent_load};
use dnsmesh_app_lib::state::AppState;
use dnsmesh_client::addressing::MAX_MESSAGE_TTL_SECONDS;
use dnsmesh_client::{Contact, DmpClient, DmpClientConfig};
use dnsmesh_net::{DnsRecordWriter, InMemoryDnsStore, NetError};
use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};
use tauri::{App, Manager};
use tokio::time::timeout;

const ZONE: &str = "dmp.example.com";

/// Passes writes on to the store, and can stop doing so.
struct Switch {
    store: Arc<InMemoryDnsStore>,
    down: AtomicBool,
    writes: AtomicUsize,
    /// Taken for writing, it makes every publish wait.
    gate: tokio::sync::RwLock<()>,
}

#[async_trait]
impl DnsRecordWriter for Switch {
    async fn publish_txt_record(
        &self,
        name: &str,
        value: &str,
        ttl: u32,
    ) -> Result<bool, NetError> {
        let _open = self.gate.read().await;
        if self.down.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.store.publish_txt_record(name, value, ttl).await
    }

    async fn delete_txt_record(&self, name: &str, value: Option<&str>) -> Result<bool, NetError> {
        self.store.delete_txt_record(name, value).await
    }
}

struct Person {
    name: &'static str,
    app: App<MockRuntime>,
    writer: Arc<Switch>,
    _dir: tempfile::TempDir,
}

impl Person {
    /// An unlocked identity whose client talks to `store`.
    async fn new(name: &'static str, store: &Arc<InMemoryDnsStore>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let app = mock_builder()
            .manage(AppState::new(dir.path().to_path_buf()))
            .build(mock_context(noop_assets()))
            .unwrap();
        let args = InitOrUnlockArgs {
            username: name.to_string(),
            passphrase: "correct horse battery staple".to_string(),
            domain: Some(ZONE.to_string()),
            confirm_pin_verifier: false,
        };
        init_or_unlock(args, app.state()).await.unwrap();
        let writer = Arc::new(Switch {
            store: store.clone(),
            down: AtomicBool::new(false),
            writes: AtomicUsize::new(0),
            gate: tokio::sync::RwLock::new(()),
        });
        let client = DmpClient::new(DmpClientConfig {
            username: name.to_string(),
            passphrase: format!("{name} passphrase"),
            domain: ZONE.to_string(),
            kdf_salt: Some(format!("{name}-test-salt-1234").into_bytes()),
            db_path: None,
            writer: writer.clone(),
            reader: store.clone(),
            rotation_chain_enabled: false,
        })
        .await
        .unwrap();
        // Group copies are only sealed to prekeys, never to the long-term
        // key, so everyone needs some. Their writes are not the test's.
        client.refresh_prekeys(8, 0).await.unwrap();
        writer.writes.store(0, std::sync::atomic::Ordering::SeqCst);
        {
            let state = app.state::<AppState>();
            let mut guard = state.active.write().await;
            let active = guard.as_mut().unwrap();
            active.client = Arc::new(client);
            active.publish_configured = true;
        }
        Self {
            name,
            app,
            writer,
            _dir: dir,
        }
    }

    fn address(&self) -> String {
        format!("{}@{ZONE}", self.name)
    }

    fn me(&self) -> GroupsArgs {
        GroupsArgs {
            identity: self.name.to_string(),
        }
    }

    async fn client(&self) -> Arc<DmpClient> {
        let state = self.app.state::<AppState>();
        let guard = state.active.read().await;
        guard.as_ref().unwrap().client.clone()
    }

    async fn knows(&self, other: &Self) {
        let contact = contact_of(other).await;
        self.client().await.add_contact(contact).await.unwrap();
    }

    async fn groups(&self) -> Vec<GroupView> {
        groups_list(self.me(), self.app.state()).await.unwrap()
    }

    async fn sync(&self) -> usize {
        groups_sync(self.me(), self.app.state())
            .await
            .unwrap()
            .len()
    }

    async fn check(&self) {
        receive_messages(self.app.state()).await.unwrap();
    }

    async fn change(&self, id: &str, change: GroupChange) {
        let args = GroupChangeArgs {
            identity: self.name.to_string(),
            group_id_hex: id.to_string(),
            change,
        };
        group_change(args, self.app.state()).await.unwrap();
    }

    fn message(&self, id: &str, text: &str) -> GroupSendArgs {
        GroupSendArgs {
            identity: self.name.to_string(),
            group_id_hex: id.to_string(),
            plaintext: text.to_string(),
            ttl_seconds: MAX_MESSAGE_TTL_SECONDS,
        }
    }

    async fn sent(&self) -> Vec<SentRow> {
        sent_load(SentLoadArgs { ttl_hours: Some(1) }, self.app.state())
            .await
            .unwrap()
    }
}

async fn contact_of(person: &Person) -> Contact {
    let client = person.client().await;
    let key = |hex: String| hex::decode(hex).unwrap().try_into().unwrap();
    Contact {
        username: person.name.to_string(),
        x25519_pk: key(client.x25519_public_key_hex()),
        ed25519_spk: key(client.ed25519_signing_public_key_hex()),
        domain: ZONE.to_string(),
    }
}

const NOBODY: [String; 0] = [];

/// Who did not get a group message.
fn missed_by(row: &SentRow) -> &[String] {
    &row.group.as_ref().unwrap().not_sent_to
}

/// alice runs a group with bob, who joined at once because he knows her.
async fn alice_and_bob() -> (Person, Person, String) {
    let store = Arc::new(InMemoryDnsStore::new());
    let alice = Person::new("alice", &store).await;
    let bob = Person::new("bob", &store).await;
    alice.knows(&bob).await;
    bob.knows(&alice).await;
    let args = GroupCreateArgs {
        identity: "alice".to_string(),
        name: "Dinner".to_string(),
        members: vec![bob.address()],
    };
    let group = group_create(args, alice.app.state()).await.unwrap();
    assert!(group.owned);
    assert_eq!(group.state, "joined");
    assert_eq!(alice.sync().await, 0);

    bob.check().await;
    let seen = bob.groups().await;
    assert_eq!(seen.len(), 1);
    assert_eq!((seen[0].state, seen[0].name.as_str()), ("joined", "Dinner"));
    assert_eq!(seen[0].owner, alice.address());
    bob.sync().await;
    alice.check().await;
    let joined = alice.groups().await[0]
        .members
        .iter()
        .find(|m| !m.is_me)
        .unwrap()
        .joined;
    assert_eq!(joined, Some(true));
    (alice, bob, group.group_id_hex)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_message_is_saved_with_its_group_on_both_sides() {
    let (alice, bob, id) = alice_and_bob().await;
    let sent = group_send(alice.message(&id, "soup or pizza"), alice.app.state())
        .await
        .unwrap();
    assert_eq!(sent.reason, None);
    let row = sent.row.unwrap();
    assert_eq!(missed_by(&row), NOBODY);
    let kept = alice.sent().await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].group, row.group);
    assert_eq!(kept[0].group.as_ref().unwrap().group_id_hex, id);

    bob.check().await;
    let rows = inbox_load(bob.app.state()).await.unwrap();
    assert_eq!(rows.len(), 1);
    let group = rows[0].group.as_ref().unwrap();
    assert_eq!(rows[0].plaintext_utf8, "soup or pizza");
    assert_eq!(group.group_id_hex, id);
    assert_eq!(group.sender, alice.address());
    assert_eq!(group.message_id_hex, row.msg_id_hex);
    assert!(!group.key_conflict);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_copy_can_be_sent_again_under_the_same_id() {
    let (alice, bob, id) = alice_and_bob().await;
    alice.writer.down.store(true, Ordering::SeqCst);
    let sent = group_send(alice.message(&id, "hello"), alice.app.state())
        .await
        .unwrap();
    assert!(sent.reason.is_some());
    let row = sent.row.unwrap();
    assert_eq!(row.group.as_ref().unwrap().not_sent_to, [bob.address()]);
    assert_eq!(alice.sent().await[0].group, row.group);

    alice.writer.down.store(false, Ordering::SeqCst);
    let retry = || GroupRetryArgs {
        identity: "alice".to_string(),
        msg_id_hex: row.msg_id_hex.clone(),
        ttl_seconds: MAX_MESSAGE_TTL_SECONDS,
    };
    let again = group_retry(retry(), alice.app.state()).await.unwrap();
    assert_eq!(again.reason, None);
    assert_eq!(alice.sent().await.len(), 1);
    assert_eq!(missed_by(&alice.sent().await[0]), NOBODY);

    // Everybody has it now, so another try sends nothing.
    let writes = alice.writer.writes.load(Ordering::SeqCst);
    group_retry(retry(), alice.app.state()).await.unwrap();
    assert_eq!(alice.writer.writes.load(Ordering::SeqCst), writes);

    bob.check().await;
    let rows = inbox_load(bob.app.state()).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].group.as_ref().unwrap().message_id_hex,
        row.msg_id_hex
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn trying_again_leaves_out_those_who_have_it() {
    let (alice, bob, id) = alice_and_bob().await;
    let kim = Person::new("kim", &alice.writer.store).await;
    alice.knows(&kim).await;
    let add = GroupChange::Add {
        addresses: vec![kim.address()],
    };
    kim.knows(&alice).await;
    alice.change(&id, add).await;
    alice.sync().await;
    kim.check().await;

    // Nothing goes to an address whose keys are in doubt.
    let mut other_keys = contact_of(&kim).await;
    other_keys.ed25519_spk = contact_of(&bob).await.ed25519_spk;
    other_keys.x25519_pk = contact_of(&bob).await.x25519_pk;
    alice.client().await.add_contact(other_keys).await.unwrap();
    let writes = || alice.writer.writes.load(Ordering::SeqCst);
    let start = writes();
    let sent = group_send(alice.message(&id, "hello"), alice.app.state())
        .await
        .unwrap();
    let row = sent.row.unwrap();
    assert_eq!(row.group.unwrap().not_sent_to, [kim.address()]);
    let one_copy = writes() - start;
    assert!(one_copy > 0);

    alice.knows(&kim).await;
    let retry = GroupRetryArgs {
        identity: "alice".to_string(),
        msg_id_hex: row.msg_id_hex,
        ttl_seconds: MAX_MESSAGE_TTL_SECONDS,
    };
    let again = group_retry(retry, alice.app.state()).await.unwrap();
    assert_eq!(again.reason, None);
    assert_eq!(writes() - start, 2 * one_copy);
    kim.check().await;
    let rows = inbox_load(kim.app.state()).await.unwrap();
    assert_eq!(rows.len(), 1, "the copy went to kim, not to bob");
    assert_eq!(rows[0].plaintext_utf8, "hello");
}

/// They may have other keys by then, and were not in the group when it was
/// written.
#[tokio::test(flavor = "multi_thread")]
async fn trying_again_leaves_out_those_who_were_added_since() {
    let (alice, bob, id) = alice_and_bob().await;
    alice.writer.down.store(true, Ordering::SeqCst);
    let sent = group_send(alice.message(&id, "hello"), alice.app.state())
        .await
        .unwrap();
    let row = sent.row.unwrap();
    assert_eq!(row.group.unwrap().not_sent_to, [bob.address()]);
    alice.writer.down.store(false, Ordering::SeqCst);

    let address = bob.address();
    alice.change(&id, GroupChange::Remove { address }).await;
    // Group times are whole seconds.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let addresses = vec![bob.address()];
    alice.change(&id, GroupChange::Add { addresses }).await;

    let writes = alice.writer.writes.load(Ordering::SeqCst);
    let retry = GroupRetryArgs {
        identity: "alice".to_string(),
        msg_id_hex: row.msg_id_hex,
        ttl_seconds: MAX_MESSAGE_TTL_SECONDS,
    };
    group_retry(retry, alice.app.state()).await.unwrap();
    assert_eq!(alice.writer.writes.load(Ordering::SeqCst), writes);
}

/// A test that has to wait longer than this has failed.
const PATIENCE: Duration = Duration::from_secs(20);

/// The user switches while a message is on its way, and comes back.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_on_its_way_stays_with_its_identity() {
    let (alice, _bob, id) = alice_and_bob().await;
    let shut = alice.writer.gate.write().await;
    let handle = alice.app.handle().clone();
    let message = alice.message(&id, "hello");
    let sending = tokio::spawn(async move { group_send(message, handle.state()).await });
    let saved = async {
        loop {
            if let Some(row) = alice.sent().await.pop() {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let row = timeout(PATIENCE, saved).await.unwrap();
    // This is all there is to see if the app dies now.
    assert_eq!(row.group.as_ref().unwrap().not_sent_to.len(), 1);
    let retry = GroupRetryArgs {
        identity: "alice".to_string(),
        msg_id_hex: row.msg_id_hex.clone(),
        ttl_seconds: MAX_MESSAGE_TTL_SECONDS,
    };
    let second = timeout(PATIENCE, group_retry(retry, alice.app.state()));
    let err = second.await.expect("waits for the first").unwrap_err();
    assert_eq!(err.message, "that message is still being sent");

    let state = alice.app.state::<AppState>();
    let session = state.active.write().await.take();
    let dave = InitOrUnlockArgs {
        username: "dave".to_string(),
        passphrase: "correct horse battery staple".to_string(),
        domain: Some(ZONE.to_string()),
        confirm_pin_verifier: false,
    };
    init_or_unlock(dave, alice.app.state()).await.unwrap();
    drop(shut);
    sending.await.unwrap().unwrap();
    assert!(alice.sent().await.is_empty(), "dave has sent nothing");

    *state.active.write().await = session;
    let kept = alice.sent().await;
    assert_eq!(kept.len(), 1);
    assert_eq!(missed_by(&kept[0]), NOBODY);
}

/// The text stays in the composer, so it must not be in the log as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_was_refused_is_not_kept() {
    let (alice, _bob, id) = alice_and_bob().await;
    let mut too_short = alice.message(&id, "hello");
    too_short.ttl_seconds = 1;
    group_send(too_short, alice.app.state()).await.unwrap_err();
    assert!(alice.sent().await.is_empty());

    group_send(alice.message(&id, "hello"), alice.app.state())
        .await
        .unwrap();
    alice.change(&id, GroupChange::Close).await;
    group_send(alice.message(&id, "again"), alice.app.state())
        .await
        .unwrap_err();
    let kept = alice.sent().await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].plaintext_utf8, "hello");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_happens_as_another_identity() {
    let (alice, _bob, id) = alice_and_bob().await;
    let mut message = alice.message(&id, "hello");
    message.identity = "carol".to_string();
    let err = group_send(message, alice.app.state()).await.unwrap_err();
    assert_eq!(err.kind, "identity_changed");
    let change = GroupChangeArgs {
        identity: "carol".to_string(),
        group_id_hex: id,
        change: GroupChange::Close,
    };
    let err = group_change(change, alice.app.state()).await.unwrap_err();
    assert_eq!(err.kind, "identity_changed");
    assert_eq!(alice.groups().await[0].state, "joined");
    assert!(alice.sent().await.is_empty());

    lock_identity(alice.app.state()).await.unwrap();
    let err = groups_list(alice.me(), alice.app.state())
        .await
        .unwrap_err();
    assert_eq!(err.kind, "not_initialized");
}

/// alice is a stranger to bob, so her groups ask first.
#[tokio::test(flavor = "multi_thread")]
async fn ignoring_takes_the_invite_away_and_leaving_keeps_the_group() {
    let store = Arc::new(InMemoryDnsStore::new());
    let alice = Person::new("alice", &store).await;
    let bob = Person::new("bob", &store).await;
    alice.knows(&bob).await;
    // A stranger has to be who they say they are.
    alice.client().await.publish_identity(true).await.unwrap();
    for name in ["One", "Two"] {
        let args = GroupCreateArgs {
            identity: "alice".to_string(),
            name: name.to_string(),
            members: vec![bob.address()],
        };
        group_create(args, alice.app.state()).await.unwrap();
    }
    alice.sync().await;
    bob.check().await;
    let seen = bob.groups().await;
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|g| g.state == "invited"));
    let id = |name: &str| {
        seen.iter()
            .find(|g| g.name == name)
            .unwrap()
            .group_id_hex
            .clone()
    };
    bob.change(&id("One"), GroupChange::Ignore).await;
    bob.change(&id("Two"), GroupChange::Join).await;
    bob.change(&id("Two"), GroupChange::Leave).await;
    let left = bob.groups().await;
    assert_eq!(left.len(), 1);
    assert_eq!((left[0].name.as_str(), left[0].state), ("Two", "left"));
}
