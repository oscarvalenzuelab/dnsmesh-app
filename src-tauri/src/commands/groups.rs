//! Group chats.
//!
//! The SDK keeps the groups in its database and sends what they have to
//! say. Changing a group only touches this device; [`groups_sync`] tells
//! the others.

use std::collections::HashSet;
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::State;

use dnsmesh_client::{
    DmpClient, Group, GroupFailure, GroupMember, GroupRetry, GroupSendOptions, GroupState,
};

use crate::commands::messaging::build_send_provider_list;
use crate::commands::sent::{
    SentGroup, SentRow, find_row, insert_row, remove_row, set_not_sent_to,
};
use crate::error::{CommandError, CommandResult};
use crate::state::AppState;

/// A group as the UI shows it.
#[derive(Debug, Clone, Serialize)]
pub struct GroupView {
    pub group_id_hex: String,
    pub name: String,
    /// `invited`, `joined`, `left` or `closed`.
    pub state: &'static str,
    /// We run this group.
    pub owned: bool,
    /// Address of whoever runs it.
    pub owner: String,
    pub members: Vec<GroupMemberView>,
}

/// One person in a [`GroupView`], including ourselves.
#[derive(Debug, Clone, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct GroupMemberView {
    pub address: String,
    pub signing_pk_hex: String,
    pub is_owner: bool,
    pub is_me: bool,
    /// Whether they answered the invite. `None` when we cannot know.
    pub joined: Option<bool>,
    /// Unix seconds.
    pub added_at: u64,
    pub has_left: bool,
    pub key_conflict: bool,
    pub blocked: bool,
}

impl From<Group> for GroupView {
    fn from(g: Group) -> Self {
        Self {
            group_id_hex: hex::encode(g.id),
            name: g.name,
            state: match g.state {
                GroupState::Invited => "invited",
                GroupState::Joined => "joined",
                // The SDK does not list ignored groups.
                GroupState::Left | GroupState::Ignored => "left",
                GroupState::Closed => "closed",
            },
            owned: g.owned,
            owner: g.owner,
            members: g.members.into_iter().map(GroupMemberView::from).collect(),
        }
    }
}

impl From<GroupMember> for GroupMemberView {
    fn from(m: GroupMember) -> Self {
        Self {
            address: m.address,
            signing_pk_hex: hex::encode(m.ed25519_spk),
            is_owner: m.is_owner,
            is_me: m.is_me,
            joined: m.joined,
            added_at: m.added_at,
            has_left: m.has_left,
            key_conflict: m.key_conflict,
            blocked: m.blocked,
        }
    }
}

/// Somebody [`groups_sync`] could not reach. It is tried again later.
#[derive(Debug, Clone, Serialize)]
pub struct GroupFailureView {
    pub group_id_hex: String,
    pub address: String,
    pub reason: String,
}

impl From<GroupFailure> for GroupFailureView {
    fn from(f: GroupFailure) -> Self {
        Self {
            group_id_hex: hex::encode(f.group_id),
            address: f.address,
            reason: f.reason,
        }
    }
}

/// What a command needs from the unlocked identity, copied out so that
/// nothing waits for the lock while the network is busy.
struct Session {
    client: Arc<DmpClient>,
    username: String,
    publish_configured: bool,
    providers: Vec<String>,
}

impl Session {
    /// The unlocked identity, if it is still the one the user acted as.
    async fn of(state: &AppState, identity: &str) -> CommandResult<Self> {
        let guard = state.active.read().await;
        let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
        if active.username != identity {
            return Err(CommandError::new(
                "identity_changed",
                "another identity is active now, so nothing was changed",
            ));
        }
        Ok(Self {
            client: Arc::clone(&active.client),
            username: active.username.clone(),
            publish_configured: active.publish_configured,
            providers: build_send_provider_list(&active.claim_via, &active.domain),
        })
    }

    fn must_publish(&self) -> CommandResult<()> {
        if self.publish_configured {
            return Ok(());
        }
        Err(CommandError::new(
            "publish_unconfigured",
            "groups need a configured publish (TSIG) destination — open Settings to add one",
        ))
    }
}

/// Group messages being sent right now.
static ON_THEIR_WAY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Keeps a message from being sent twice at once. The second one would
/// overwrite what the first noted about who got it.
struct OnItsWay(String);

impl OnItsWay {
    fn start(msg_id_hex: &str) -> CommandResult<Self> {
        let mut guard = ON_THEIR_WAY.lock();
        if guard.get_or_insert_default().insert(msg_id_hex.to_string()) {
            return Ok(Self(msg_id_hex.to_string()));
        }
        Err(CommandError::new(
            "validation",
            "that message is still being sent",
        ))
    }
}

impl Drop for OnItsWay {
    fn drop(&mut self) {
        if let Some(ids) = ON_THEIR_WAY.lock().as_mut() {
            ids.remove(&self.0);
        }
    }
}

fn id_bytes(hex_id: &str) -> CommandResult<[u8; 16]> {
    hex::decode(hex_id)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| CommandError::new("validation", "that is not a group or message id"))
}

fn as_strs(all: &[String]) -> Vec<&str> {
    all.iter().map(|s| s.trim()).collect()
}

/// Args that only name the identity.
#[derive(Debug, Clone, Deserialize)]
pub struct GroupsArgs {
    /// Identity the user is acting as; see
    /// [`crate::commands::messaging::SendMessageArgs::identity`].
    pub identity: String,
}

/// Every group, except invites that were turned down.
#[tauri::command]
pub async fn groups_list(
    args: GroupsArgs,
    state: State<'_, AppState>,
) -> CommandResult<Vec<GroupView>> {
    let session = Session::of(&state, &args.identity).await?;
    let groups = session.client.groups()?;
    Ok(groups.into_iter().map(GroupView::from).collect())
}

/// Args for [`group_create`].
#[derive(Debug, Clone, Deserialize)]
pub struct GroupCreateArgs {
    pub identity: String,
    pub name: String,
    /// `user@host` of pinned contacts.
    pub members: Vec<String>,
}

#[tauri::command]
pub async fn group_create(
    args: GroupCreateArgs,
    state: State<'_, AppState>,
) -> CommandResult<GroupView> {
    let session = Session::of(&state, &args.identity).await?;
    session.must_publish()?;
    let group = session
        .client
        .create_group(&args.name, &as_strs(&args.members))?;
    Ok(group.into())
}

/// One change to a group.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupChange {
    Add { addresses: Vec<String> },
    Remove { address: String },
    Rename { name: String },
    Close,
    Join,
    Ignore,
    Leave,
}

/// Args for [`group_change`].
#[derive(Debug, Clone, Deserialize)]
pub struct GroupChangeArgs {
    pub identity: String,
    pub group_id_hex: String,
    pub change: GroupChange,
}

#[tauri::command]
pub async fn group_change(args: GroupChangeArgs, state: State<'_, AppState>) -> CommandResult<()> {
    let session = Session::of(&state, &args.identity).await?;
    let id = id_bytes(&args.group_id_hex)?;
    let client = &session.client;
    // Nobody is told about an ignored invite. Everything else has to go out.
    if !matches!(args.change, GroupChange::Ignore) {
        session.must_publish()?;
    }
    match args.change {
        GroupChange::Add { addresses } => {
            client.add_group_members(&id, &as_strs(&addresses))?;
        }
        GroupChange::Remove { address } => {
            client.remove_group_member(&id, &address)?;
        }
        GroupChange::Rename { name } => {
            client.rename_group(&id, &name)?;
        }
        GroupChange::Close => client.close_group(&id)?,
        GroupChange::Join => {
            client.join_group(&id)?;
        }
        GroupChange::Ignore => client.ignore_group(&id)?,
        GroupChange::Leave => client.leave_group(&id)?,
    }
    Ok(())
}

/// Send what groups still have to say: invites, new lists, answers and
/// goodbyes. Returns who could not be reached.
#[tauri::command]
pub async fn groups_sync(
    args: GroupsArgs,
    state: State<'_, AppState>,
) -> CommandResult<Vec<GroupFailureView>> {
    let session = Session::of(&state, &args.identity).await?;
    if !session.publish_configured {
        return Ok(Vec::new());
    }
    let providers: Vec<&str> = session.providers.iter().map(String::as_str).collect();
    let failures = session.client.sync_groups(&providers).await?;
    Ok(failures.into_iter().map(GroupFailureView::from).collect())
}

/// Args for [`group_send`].
#[derive(Debug, Clone, Deserialize)]
pub struct GroupSendArgs {
    pub identity: String,
    pub group_id_hex: String,
    pub plaintext: String,
    pub ttl_seconds: u64,
}

/// Args for [`group_retry`].
#[derive(Debug, Clone, Deserialize)]
pub struct GroupRetryArgs {
    pub identity: String,
    /// The sent message some people did not get.
    pub msg_id_hex: String,
    pub ttl_seconds: u64,
}

/// What [`group_send`] and [`group_retry`] did.
#[derive(Debug, Clone, Serialize)]
pub struct GroupSendResult {
    /// The message as it stands now. `None` when the user deleted it meanwhile.
    pub row: Option<SentRow>,
    /// Why the first person who did not get a copy did not.
    pub reason: Option<String>,
}

/// Write to everyone else in a group.
///
/// The message is in the sent log before the first copy leaves, marked as
/// not sent to anybody. If the app dies in the middle, it can be tried again
/// under the same id, and nobody sees it twice.
#[tauri::command]
pub async fn group_send(
    args: GroupSendArgs,
    state: State<'_, AppState>,
) -> CommandResult<GroupSendResult> {
    let session = Session::of(&state, &args.identity).await?;
    session.must_publish()?;
    let id = id_bytes(&args.group_id_hex)?;
    let to: Vec<String> = session
        .client
        .groups()?
        .into_iter()
        .find(|g| g.id == id)
        .ok_or_else(|| CommandError::new("group", "there is no such group"))?
        .members
        .into_iter()
        .filter(|m| !m.is_me && !m.has_left)
        .map(|m| m.address)
        .collect();
    if to.is_empty() {
        return Err(CommandError::new(
            "group",
            "nobody else is in this group yet",
        ));
    }
    let message_id: [u8; 16] = rand::random();
    let row = SentRow {
        msg_id_hex: hex::encode(message_id),
        recipient: String::new(),
        timestamp: crate::commands::sent::now_secs(),
        plaintext_utf8: args.plaintext,
        group: Some(SentGroup {
            group_id_hex: args.group_id_hex.to_ascii_lowercase(),
            not_sent_to: to,
        }),
        // Group copies never fall back to the long-term key.
        forward_secret: None,
    };
    let msg_id_hex = row.msg_id_hex.clone();
    let _turn = OnItsWay::start(&msg_id_hex)?;
    insert_row(&state, &session.username, &session.client, row.clone()).await?;
    let sent = deliver(&state, &session, &id, row, args.ttl_seconds).await;
    if sent.is_err() {
        // The SDK refused it before anything left.
        let removed = remove_row(&state, &session.username, &session.client, &msg_id_hex).await;
        if let Err(e) = removed {
            tracing::error!(error = %e.message, "could not take back a refused group message");
        }
    }
    sent
}

/// Send a message again, only to those who did not get it.
#[tauri::command]
pub async fn group_retry(
    args: GroupRetryArgs,
    state: State<'_, AppState>,
) -> CommandResult<GroupSendResult> {
    let session = Session::of(&state, &args.identity).await?;
    session.must_publish()?;
    let _turn = OnItsWay::start(&args.msg_id_hex)?;
    let mut row = find_row(&state, &session.username, &session.client, &args.msg_id_hex)
        .await?
        .ok_or_else(|| CommandError::new("validation", "that message is gone"))?;
    let group = row
        .group
        .as_mut()
        .ok_or_else(|| CommandError::new("validation", "that is not a group message"))?;
    let id = id_bytes(&group.group_id_hex)?;
    // Whoever was taken off and added again since does not get messages from
    // before, and may have other keys now.
    let sent_at = row.timestamp;
    let came_later: Vec<String> = session
        .client
        .groups()?
        .into_iter()
        .filter(|g| g.id == id)
        .flat_map(|g| g.members)
        .filter(|m| m.added_at > sent_at)
        .map(|m| m.address)
        .collect();
    group.not_sent_to.retain(|a| !came_later.contains(a));
    deliver(&state, &session, &id, row, args.ttl_seconds).await
}

/// Send `row` to everyone it names as missing, and note who still is. An error
/// means that nothing was sent.
async fn deliver(
    state: &AppState,
    session: &Session,
    id: &[u8; 16],
    mut row: SentRow,
    ttl_seconds: u64,
) -> CommandResult<GroupSendResult> {
    let to = row
        .group
        .as_ref()
        .map_or(&[][..], |g| g.not_sent_to.as_slice());
    let options = GroupSendOptions {
        ttl_seconds,
        retry: Some(GroupRetry {
            message_id: id_bytes(&row.msg_id_hex)?,
            to,
        }),
    };
    let sent = session
        .client
        .send_group_message(id, row.plaintext_utf8.as_bytes(), &options)
        .await?;
    let mut reason = None;
    let mut missing = Vec::new();
    for copy in sent.copies {
        if let Some(error) = copy.error {
            reason.get_or_insert(error);
            missing.push(copy.address);
        }
    }
    let saved = set_not_sent_to(
        state,
        &session.username,
        &session.client,
        &row.msg_id_hex,
        missing.clone(),
    )
    .await;
    if let Err(e) = &saved {
        // It went out, so this is not a failed send. After a restart the
        // message can be tried again, which nobody sees twice.
        tracing::error!(error = %e.message, "could not note who got a group message");
    }
    if let Some(group) = row.group.as_mut() {
        group.not_sent_to = missing;
    }
    Ok(GroupSendResult {
        row: saved.unwrap_or(true).then_some(row),
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape `api.ts` sends.
    #[test]
    fn changes_parse_from_the_frontend_shape() {
        let parse = |s: &str| serde_json::from_str::<GroupChange>(s).unwrap();
        assert!(matches!(parse(r#"{"kind":"join"}"#), GroupChange::Join));
        assert!(matches!(
            parse(r#"{"kind":"add","addresses":["kim@a.zone"]}"#),
            GroupChange::Add { addresses } if addresses == ["kim@a.zone"]
        ));
        assert!(matches!(
            parse(r#"{"kind":"rename","name":"Dinner"}"#),
            GroupChange::Rename { name } if name == "Dinner"
        ));
    }

    #[test]
    fn ids_must_be_sixteen_bytes() {
        assert_eq!(id_bytes(&"ab".repeat(16)).unwrap(), [0xab; 16]);
        for bad in ["", "ab", "zz", &"ab".repeat(17)] {
            assert_eq!(id_bytes(bad).unwrap_err().kind, "validation", "{bad}");
        }
    }
}
