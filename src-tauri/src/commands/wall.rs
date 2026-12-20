//! Public wall: read the node's feed, post, and delete your own posts.
//!
//! The feed and the posting policy come from the node's HTTP API
//! (`GET /v1/wall`, `GET /v1/wall/policy`). Posts and deletes go out as
//! DNS UPDATEs through the identity's publish writer. Every post shown is
//! checked against its author's published identity first; the node's own
//! copy of the text is never shown.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::State;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use dnsmesh_client::{ClientError, DmpClient};
use dnsmesh_core::wall::{WallPost, WallTextProblem};
use dnsmesh_net::NetError;

use crate::error::{CommandError, CommandResult};
use crate::state::{AppState, PublishConfig};

/// Same budget as the app's other node HTTP calls.
const WALL_HTTP_TIMEOUT: Duration = Duration::from_secs(5);

/// How many posts are checked against their author's identity at once.
const VERIFY_CONCURRENCY: usize = 8;

pub(crate) const WALL_REFUSED: &str = "Your node did not accept this post. You may be over \
     today's limit, posting may be off for you on this node, or your computer's clock may be \
     wrong.";
pub(crate) const WALL_UNREACHABLE: &str =
    "Could not reach your node's wall. Check your connection and try again.";
pub(crate) const WALL_UNCHECKED: &str = "Could not check who wrote the posts on your node's \
     wall. Check your connection and try again.";
pub(crate) const POST_ALREADY_GONE: &str = "That post is already gone.";
const NO_WALL: &str = "Your node does not have a public wall.";
const UNCONFIGURED: &str =
    "the wall needs a configured publish (TSIG) destination — open Settings to add one";

/// Base URL of the node's HTTP API: the registration endpoint when one was
/// remembered, otherwise `https://<zone>`.
pub fn wall_base_url(cfg: &PublishConfig) -> String {
    match cfg
        .endpoint
        .as_deref()
        .map(|e| e.trim().trim_end_matches('/'))
        .filter(|e| !e.is_empty())
    {
        Some(endpoint) => endpoint.to_string(),
        None => format!("https://{}", normalize_zone(&cfg.zone)),
    }
}

/// The zone as the node and the library compare it.
fn normalize_zone(zone: &str) -> String {
    zone.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn text_problem_sentence(problem: WallTextProblem) -> &'static str {
    match problem {
        WallTextProblem::Empty => "Write something before posting.",
        WallTextProblem::TooLong => "This post is longer than your node allows.",
        WallTextProblem::ControlChars => {
            "This post contains characters that cannot be posted. Line breaks are fine; other \
             control characters are not."
        }
    }
}

/// Error mapping for the wall commands. Anything not wall-specific falls
/// through to the app-wide mapping.
pub(crate) fn wall_error(err: ClientError) -> CommandError {
    match err {
        ClientError::Net(NetError::UpdateRejected { .. }) | ClientError::PublishFailed { .. } => {
            CommandError::new("wall_refused", WALL_REFUSED)
        }
        ClientError::Net(NetError::UpdateNoResponse { .. }) => {
            CommandError::new("wall_unreachable", WALL_UNREACHABLE)
        }
        ClientError::InvalidWallPost(problem) => {
            CommandError::new("wall_invalid", text_problem_sentence(problem))
        }
        other => CommandError::from(other),
    }
}

fn unreachable() -> CommandError {
    CommandError::new("wall_unreachable", WALL_UNREACHABLE)
}

/// What the node lets this identity do on its wall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WallPolicyView {
    /// `false` when the node has no wall (older nodes answer 404).
    pub available: bool,
    pub posting: String,
    pub allowed: Option<bool>,
    pub max_chars: u32,
    pub daily_limit: u32,
    pub remaining: Option<u32>,
}

impl WallPolicyView {
    pub fn unavailable() -> Self {
        Self {
            available: false,
            posting: "off".into(),
            allowed: Some(false),
            max_chars: 0,
            daily_limit: 0,
            remaining: Some(0),
        }
    }
}

/// `GET /v1/wall/policy` body (`WallPolicy.public_dict` on the node).
#[derive(Debug, Deserialize)]
struct PolicyWire {
    posting: String,
    #[serde(default)]
    allowed: Option<bool>,
    max_chars: u32,
    daily_limit: u32,
    #[serde(default)]
    remaining: Option<u32>,
}

pub(crate) fn parse_policy(body: &str) -> CommandResult<WallPolicyView> {
    let p: PolicyWire = serde_json::from_str(body).map_err(|_| unreachable())?;
    Ok(WallPolicyView {
        available: true,
        posting: p.posting,
        allowed: p.allowed,
        max_chars: p.max_chars,
        daily_limit: p.daily_limit,
        remaining: p.remaining,
    })
}

/// One post as the app shows it. Everything but `origin` comes from the
/// signed post, not from the node's row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WallPostView {
    pub id: String,
    pub author: String,
    pub origin: String,
    pub ts: u64,
    pub text: String,
    pub mine: bool,
}

/// A row of `GET /v1/wall`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct FeedRow {
    id: String,
    author: String,
    origin: String,
    wire: String,
}

#[derive(Debug, Deserialize)]
struct FeedWire {
    #[serde(default)]
    posts: Vec<FeedRow>,
}

pub(crate) fn parse_feed_rows(body: &str) -> CommandResult<Vec<FeedRow>> {
    let feed: FeedWire = serde_json::from_str(body).map_err(|_| unreachable())?;
    Ok(feed.posts)
}

/// The view of `row` if the verified `post` is the one the row says it is:
/// same zone as the row's origin, same `username@zone` as its author, same id.
fn accept(row: &FeedRow, post: &WallPost, me: &str) -> Option<WallPostView> {
    let zone = normalize_zone(&post.zone);
    let author = format!("{}@{}", post.username, zone);
    let row_author = row
        .author
        .rsplit_once('@')
        .map(|(u, z)| format!("{u}@{}", normalize_zone(z)));
    let id = post.post_id_hex();
    let agrees = normalize_zone(&row.origin) == zone
        && row_author.as_deref() == Some(author.as_str())
        && row.id.eq_ignore_ascii_case(&id);
    agrees.then(|| WallPostView {
        mine: author == me,
        id,
        author,
        origin: zone,
        ts: post.ts,
        text: post.text.clone(),
    })
}

/// Parse a `GET /v1/wall` body and keep only the posts `verify` accepts and
/// whose row agrees with the signed post, in the node's order. At most
/// [`VERIFY_CONCURRENCY`] checks run at once. When every check failed
/// outright, the result is an error rather than an empty wall.
pub(crate) async fn parse_feed<F, Fut>(
    body: &str,
    me: &str,
    verify: F,
) -> CommandResult<Vec<WallPostView>>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Option<WallPost>, ClientError>> + Send + 'static,
{
    let rows = parse_feed_rows(body)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let permits = Arc::new(Semaphore::new(VERIFY_CONCURRENCY));
    let mut checks = JoinSet::new();
    for (i, row) in rows.iter().enumerate() {
        let permits = Arc::clone(&permits);
        let check = verify(row.wire.clone());
        checks.spawn(async move {
            let _permit = permits.acquire_owned().await;
            (i, check.await)
        });
    }
    let mut verified: Vec<Option<WallPost>> = vec![None; rows.len()];
    let mut failed = 0usize;
    while let Some(joined) = checks.join_next().await {
        match joined {
            Ok((i, Ok(post))) => verified[i] = post,
            Ok((_, Err(e))) => {
                tracing::debug!("wall post could not be checked: {e}");
                failed += 1;
            }
            Err(e) => {
                tracing::debug!("wall post check did not finish: {e}");
                failed += 1;
            }
        }
    }
    if failed == rows.len() {
        return Err(CommandError::new("wall_unreachable", WALL_UNCHECKED));
    }
    Ok(rows
        .iter()
        .zip(verified)
        .filter_map(|(row, post)| accept(row, post.as_ref()?, me))
        .collect())
}

/// The wire of this identity's post `id` in a feed, or the "already gone"
/// error when it is not there.
pub(crate) fn find_own_wire(feed: &[FeedRow], me: &str, id: &str) -> CommandResult<String> {
    feed.iter()
        .find(|r| {
            r.id.eq_ignore_ascii_case(id)
                && r.author
                    .rsplit_once('@')
                    .map(|(u, z)| format!("{u}@{}", normalize_zone(z)))
                    .as_deref()
                    == Some(me)
        })
        .map(|r| r.wire.clone())
        .ok_or_else(|| CommandError::new("wall_invalid", POST_ALREADY_GONE))
}

/// What a wall command needs from the unlocked identity, copied out so the
/// lock is not held across network calls.
struct WallSession {
    client: Arc<DmpClient>,
    username: String,
    /// `username@zone` as the node writes a post's author.
    address: String,
    base_url: String,
}

impl WallSession {
    async fn of(state: &AppState, identity: &str) -> CommandResult<Self> {
        let (client, username, domain) = {
            let guard = state.active.read().await;
            let active = guard.as_ref().ok_or_else(CommandError::not_initialized)?;
            if active.username != identity {
                return Err(CommandError::new(
                    "identity_changed",
                    "another identity is active now, so nothing was changed",
                ));
            }
            (
                Arc::clone(&active.client),
                active.username.clone(),
                active.domain.clone(),
            )
        };
        let publish = state
            .load_identity_config(&username)
            .map_err(CommandError::from)?
            .publish
            .ok_or_else(|| CommandError::new("publish_unconfigured", UNCONFIGURED))?;
        Ok(Self {
            client,
            address: format!("{username}@{}", normalize_zone(&domain)),
            username,
            base_url: wall_base_url(&publish),
        })
    }

    fn http() -> CommandResult<reqwest::Client> {
        reqwest::ClientBuilder::new()
            .timeout(WALL_HTTP_TIMEOUT)
            .build()
            .map_err(|e| CommandError::new("net", format!("building HTTP client failed: {e}")))
    }

    /// Body of a GET, `None` on 404 (a node without walls).
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> CommandResult<Option<String>> {
        let resp = Self::http()?
            .get(format!("{}{path}", self.base_url))
            .query(query)
            .send()
            .await
            .map_err(|_| unreachable())?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(unreachable());
        }
        resp.text().await.map(Some).map_err(|_| unreachable())
    }

    async fn policy(&self) -> CommandResult<WallPolicyView> {
        match self
            .get("/v1/wall/policy", &[("user", &self.username)])
            .await?
        {
            Some(body) => parse_policy(&body),
            None => Ok(WallPolicyView::unavailable()),
        }
    }

    async fn feed_body(&self) -> CommandResult<Option<String>> {
        self.get("/v1/wall", &[]).await
    }
}

/// The node's wall policy for this identity. A node without walls is
/// `available: false`, not an error.
#[tauri::command]
pub async fn wall_policy(
    identity: String,
    state: State<'_, AppState>,
) -> CommandResult<WallPolicyView> {
    WallSession::of(&state, &identity).await?.policy().await
}

/// The node's wall, keeping only posts that verify against their author's
/// published identity. Empty on a node without walls.
#[tauri::command]
pub async fn wall_feed(
    identity: String,
    state: State<'_, AppState>,
) -> CommandResult<Vec<WallPostView>> {
    let session = WallSession::of(&state, &identity).await?;
    let Some(body) = session.feed_body().await? else {
        return Ok(Vec::new());
    };
    let client = Arc::clone(&session.client);
    parse_feed(&body, &session.address, move |wire: String| {
        let client = Arc::clone(&client);
        async move { client.verify_wall_post(&wire).await }
    })
    .await
}

/// Post `text` to this identity's wall.
#[tauri::command]
pub async fn wall_post(
    identity: String,
    text: String,
    state: State<'_, AppState>,
) -> CommandResult<WallPostView> {
    let session = WallSession::of(&state, &identity).await?;
    let policy = session.policy().await?;
    if !policy.available {
        return Err(CommandError::new("wall_unavailable", NO_WALL));
    }
    if policy.allowed == Some(false) || policy.remaining == Some(0) {
        return Err(CommandError::new("wall_refused", WALL_REFUSED));
    }
    let max_chars = usize::try_from(policy.max_chars).unwrap_or(usize::MAX);
    let (post, _wire) = session
        .client
        .publish_wall_post(&text, max_chars)
        .await
        .map_err(wall_error)?;
    let zone = normalize_zone(&post.zone);
    Ok(WallPostView {
        id: post.post_id_hex(),
        author: format!("{}@{zone}", post.username),
        origin: zone,
        ts: post.ts,
        text: post.text,
        mine: true,
    })
}

/// Delete this identity's post `id`, found by its exact wire in a fresh
/// read of the node's wall.
#[tauri::command]
pub async fn wall_delete(
    identity: String,
    id: String,
    state: State<'_, AppState>,
) -> CommandResult<()> {
    let session = WallSession::of(&state, &identity).await?;
    let Some(body) = session.feed_body().await? else {
        return Err(CommandError::new("wall_invalid", POST_ALREADY_GONE));
    };
    let wire = find_own_wire(&parse_feed_rows(&body)?, &session.address, id.trim())?;
    session
        .client
        .delete_wall_post(&wire)
        .await
        .map_err(wall_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dnsmesh_client::ClientError;
    use dnsmesh_core::crypto::DmpCrypto;
    use dnsmesh_core::wall::{WallPost, WallTextProblem};
    use dnsmesh_net::NetError;

    fn publish(endpoint: Option<&str>) -> PublishConfig {
        PublishConfig {
            zone: "mesh.example.".into(),
            server: "192.0.2.1:53".into(),
            tsig_key_name: "k".into(),
            tsig_algorithm: "hmac-sha256".into(),
            tsig_secret_path: "tsig.key".into(),
            endpoint: endpoint.map(str::to_string),
        }
    }

    #[test]
    fn wall_base_url_prefers_endpoint() {
        let cfg = publish(Some("https://node.example.org/"));
        assert_eq!(wall_base_url(&cfg), "https://node.example.org");
    }

    #[test]
    fn wall_base_url_falls_back_to_zone() {
        assert_eq!(wall_base_url(&publish(None)), "https://mesh.example");
        assert_eq!(wall_base_url(&publish(Some("  "))), "https://mesh.example");
    }

    #[test]
    fn update_rejected_maps_to_wall_refused() {
        let err = wall_error(ClientError::Net(NetError::UpdateRejected {
            name: "wall.x".into(),
            server: "192.0.2.1".into(),
            rcode: "REFUSED".into(),
        }));
        assert_eq!(err.kind, "wall_refused");
        assert_eq!(err.message, WALL_REFUSED);
        assert!(err.message.contains("clock"));
    }

    #[test]
    fn no_answer_to_an_update_maps_to_wall_unreachable() {
        let err = wall_error(ClientError::Net(NetError::UpdateNoResponse {
            name: "wall.x".into(),
            server: "192.0.2.1".into(),
            tried: "UDP: no response".into(),
        }));
        assert_eq!(err.kind, "wall_unreachable");
        assert_eq!(err.message, WALL_UNREACHABLE);
    }

    #[test]
    fn invalid_text_maps_to_wall_invalid() {
        let mut messages = Vec::new();
        for problem in [
            WallTextProblem::Empty,
            WallTextProblem::TooLong,
            WallTextProblem::ControlChars,
        ] {
            let err = wall_error(ClientError::InvalidWallPost(problem));
            assert_eq!(err.kind, "wall_invalid");
            assert!(!err.message.is_empty());
            messages.push(err.message);
        }
        messages.dedup();
        assert_eq!(messages.len(), 3, "one sentence per problem");
        let err = wall_error(ClientError::WallUsernameNotAllowed {
            username: "Alice".into(),
        });
        assert_eq!(err.kind, "wall_invalid");
        assert!(err.message.contains("cannot post on walls"));
    }

    fn post(c: &DmpCrypto, id: u8, user: &str, zone: &str, text: &str) -> (WallPost, String) {
        let p = WallPost {
            post_id: [id; 16],
            ts: 1_766_188_800 + u64::from(id),
            username: user.into(),
            zone: zone.into(),
            ed25519_spk: c.signing_public_key_bytes(),
            text: text.into(),
        };
        let wire = p.sign(c).unwrap();
        (p, wire)
    }

    fn row(p: &WallPost, author: &str, origin: &str, wire: &str) -> serde_json::Value {
        serde_json::json!({
            "id": p.post_id_hex(),
            "author": author,
            "origin": origin,
            "ts": p.ts,
            "text": p.text,
            "wire": wire,
        })
    }

    #[tokio::test]
    async fn feed_drops_posts_that_fail_verification() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (good, good_wire) = post(&c, 1, "alice", "mesh.example", "hello");
        let (bad, bad_wire) = post(&c, 2, "alice", "mesh.example", "unverified");
        let (mine, mine_wire) = post(&c, 3, "me", "mesh.example", "my own");
        let body = serde_json::json!({
            "zone": "mesh.example",
            "posts": [
                row(&good, "alice@mesh.example", "mesh.example", &good_wire),
                row(&bad, "alice@mesh.example", "mesh.example", &bad_wire),
                row(&mine, "me@mesh.example", "mesh.example", &mine_wire),
            ],
        })
        .to_string();
        let bad_id = bad.post_id_hex();
        let views =
            parse_feed(&body, "me@mesh.example", move |wire: String| {
                let bad_id = bad_id.clone();
                async move {
                    Ok(WallPost::parse_and_verify(&wire).filter(|p| p.post_id_hex() != bad_id))
                }
            })
            .await
            .unwrap();
        let ids: Vec<&str> = views.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, vec![good.post_id_hex(), mine.post_id_hex()]);
        assert_eq!(views[0].text, "hello");
        assert_eq!(views[0].author, "alice@mesh.example");
        assert!(!views[0].mine);
        assert!(views[1].mine);
    }

    #[tokio::test]
    async fn feed_drops_posts_whose_row_disagrees_with_the_signed_post() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (a, a_wire) = post(&c, 1, "alice", "mesh.example", "relabelled origin");
        let (b, b_wire) = post(&c, 2, "alice", "mesh.example", "relabelled author");
        let (d, d_wire) = post(&c, 3, "alice", "Other.Example", "gossiped");
        let body = serde_json::json!({
            "zone": "mesh.example",
            "posts": [
                row(&a, "alice@mesh.example", "other.example", &a_wire),
                row(&b, "bob@mesh.example", "mesh.example", &b_wire),
                // a post from another zone, served with that zone as its origin
                row(&d, "alice@Other.Example", "other.example.", &d_wire),
            ],
        })
        .to_string();
        let views = parse_feed(&body, "me@mesh.example", |wire: String| async move {
            Ok(WallPost::parse_and_verify(&wire))
        })
        .await
        .unwrap();
        let ids: Vec<String> = views.iter().map(|v| v.id.clone()).collect();
        assert_eq!(ids, vec![d.post_id_hex()]);
    }

    #[tokio::test]
    async fn feed_shown_text_comes_from_the_signed_post() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (p, wire) = post(&c, 1, "alice", "mesh.example", "signed words");
        let mut r = row(&p, "alice@mesh.example", "mesh.example", &wire);
        r["text"] = "edited by the node".into();
        r["ts"] = 1.into();
        let body = serde_json::json!({ "zone": "mesh.example", "posts": [r] }).to_string();
        let views = parse_feed(&body, "me@mesh.example", |wire: String| async move {
            Ok(WallPost::parse_and_verify(&wire))
        })
        .await
        .unwrap();
        assert_eq!(views[0].text, "signed words");
        assert_eq!(views[0].ts, p.ts);
    }

    #[tokio::test]
    async fn feed_is_an_error_when_no_post_could_be_checked() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (p, wire) = post(&c, 1, "alice", "mesh.example", "x");
        let body = serde_json::json!({
            "zone": "mesh.example",
            "posts": [row(&p, "alice@mesh.example", "mesh.example", &wire)],
        })
        .to_string();
        let err = parse_feed(&body, "me@mesh.example", |_wire: String| async move {
            Err(ClientError::Net(NetError::NoUsableAnswer))
        })
        .await
        .unwrap_err();
        assert_eq!(err.kind, "wall_unreachable");
        // an empty feed is not that error
        let empty = r#"{"zone":"mesh.example","posts":[]}"#;
        let views = parse_feed(empty, "me@mesh.example", |_wire: String| async move {
            Err(ClientError::Net(NetError::NoUsableAnswer))
        })
        .await
        .unwrap();
        assert!(views.is_empty());
    }

    #[tokio::test]
    async fn feed_checks_at_most_eight_posts_at_once() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let rows: Vec<serde_json::Value> = (1..=20u8)
            .map(|i| {
                let (p, wire) = post(&c, i, "alice", "mesh.example", "x");
                row(&p, "alice@mesh.example", "mesh.example", &wire)
            })
            .collect();
        let body = serde_json::json!({ "zone": "mesh.example", "posts": rows }).to_string();
        let now = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (n, pk) = (now.clone(), peak.clone());
        let views = parse_feed(&body, "me@mesh.example", move |wire: String| {
            let (n, pk) = (n.clone(), pk.clone());
            async move {
                let cur = n.fetch_add(1, Ordering::SeqCst) + 1;
                pk.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                n.fetch_sub(1, Ordering::SeqCst);
                Ok(WallPost::parse_and_verify(&wire))
            }
        })
        .await
        .unwrap();
        assert_eq!(views.len(), 20);
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak <= 8 && peak > 1, "peak concurrency was {peak}");
        // newest first, as the node sent them
        let ts: Vec<u64> = views.iter().map(|v| v.ts).collect();
        let mut sorted = ts.clone();
        sorted.sort_unstable();
        assert_eq!(ts, sorted, "order is the node's order");
    }

    #[test]
    fn policy_parses_the_node_answer() {
        let body = r#"{"posting":"open","allowed":true,"max_chars":280,
            "daily_limit":20,"remaining":17,"max_age_seconds":604800,"feed_size":200}"#;
        let p = parse_policy(body).unwrap();
        assert!(p.available);
        assert_eq!(p.posting, "open");
        assert_eq!(p.allowed, Some(true));
        assert_eq!(p.max_chars, 280);
        assert_eq!(p.daily_limit, 20);
        assert_eq!(p.remaining, Some(17));
        let anon = r#"{"posting":"open","allowed":null,"max_chars":280,
            "daily_limit":20,"remaining":null}"#;
        let p = parse_policy(anon).unwrap();
        assert_eq!((p.allowed, p.remaining), (None, None));
    }

    #[test]
    fn a_node_without_walls_is_unavailable_not_an_error() {
        let p = WallPolicyView::unavailable();
        assert!(!p.available);
        assert_eq!(p.allowed, Some(false));
    }

    #[test]
    fn delete_finds_only_this_identitys_post() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (mine, mine_wire) = post(&c, 1, "me", "mesh.example", "x");
        let (theirs, theirs_wire) = post(&c, 2, "alice", "mesh.example", "y");
        let body = serde_json::json!({
            "zone": "mesh.example",
            "posts": [
                row(&mine, "me@mesh.example", "mesh.example", &mine_wire),
                row(&theirs, "alice@mesh.example", "mesh.example", &theirs_wire),
            ],
        })
        .to_string();
        let feed = parse_feed_rows(&body).unwrap();
        assert_eq!(
            find_own_wire(&feed, "me@mesh.example", &mine.post_id_hex()).unwrap(),
            mine_wire
        );
        let err = find_own_wire(&feed, "me@mesh.example", &theirs.post_id_hex()).unwrap_err();
        assert_eq!(err.kind, "wall_invalid");
        assert_eq!(err.message, POST_ALREADY_GONE);
        let err = find_own_wire(&feed, "me@mesh.example", "00").unwrap_err();
        assert_eq!(err.message, POST_ALREADY_GONE);
    }
}
