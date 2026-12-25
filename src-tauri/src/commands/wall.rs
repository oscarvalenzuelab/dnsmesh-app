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
// An empty identity answer is either a lookup failure or an author who removed
// their identity; the two look the same, so the sentence names both.
pub(crate) const WALL_UNCHECKED: &str = "None of the posts here could be checked against their \
     author's published identity. Your connection's name lookups may be failing, or the authors \
     may have removed their identities.";
pub(crate) const DELETE_REFUSED: &str =
    "Your node did not accept this delete. Try again in a minute.";
pub(crate) const NODE_BUSY: &str = "Your node is busy. Try again in a minute.";
pub(crate) const POST_ALREADY_GONE: &str = "That post is already gone.";
const NO_WALL: &str = "Your node does not have a public wall.";
const UNCONFIGURED: &str =
    "the wall needs a configured publish (TSIG) destination — open Settings to add one";

const BAD_SAVED_ENDPOINT: &str = "Your node's saved address is not usable. Register with \
     your node again in Settings.";

/// The one check for a node address, used when it is saved and again before
/// it is used. Returns the address as the URL parser serialises it, without
/// a trailing `/`, so a request goes exactly where was checked. The error is
/// the end of a sentence starting "the endpoint …".
pub(crate) fn parse_endpoint(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim();
    // A parser reads `\` as `/` after a special scheme, so `https://\evil`
    // would name a host the user never typed.
    if raw.contains('\\') || raw.chars().any(char::is_control) {
        return Err("must not contain backslashes or control characters");
    }
    let Some(rest) = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
    else {
        return Err("must start with http:// or https://");
    };
    // The parser also skips extra slashes after a special scheme, so it
    // would read `https:///evil` as host `evil`; the host must follow `//`.
    if rest.starts_with('/') {
        return Err("must name a host");
    }
    let Ok(url) = reqwest::Url::parse(raw) else {
        return Err("must name a host");
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err("must start with http:// or https://");
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("must name a host");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("must not carry a user name or password");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("must not carry a query or fragment");
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Base URL of the node's HTTP API: the registration endpoint when one was
/// remembered, otherwise `https://<zone>`. Checked here as well as when it
/// was saved, so a bad saved value never becomes a request.
pub fn wall_base_url(cfg: &PublishConfig) -> CommandResult<String> {
    let candidate = match cfg
        .endpoint
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        Some(endpoint) => endpoint.to_string(),
        None => format!("https://{}", normalize_zone(&cfg.zone)),
    };
    parse_endpoint(&candidate)
        .map_err(|_| CommandError::new("wall_unreachable", BAD_SAVED_ENDPOINT))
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

/// Error mapping for a delete: a refusal gets its own sentence.
pub(crate) fn wall_delete_error(err: ClientError) -> CommandError {
    match err {
        ClientError::Net(NetError::UpdateRejected { .. }) | ClientError::PublishFailed { .. } => {
            CommandError::new("wall_refused", DELETE_REFUSED)
        }
        other => wall_error(other),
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
            posting: "nobody".into(),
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

/// The checked feed, and how many rows were left out because they could
/// not be checked. While that is above zero the wall is not known to be
/// empty, even when `posts` is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WallFeedView {
    pub posts: Vec<WallPostView>,
    pub unchecked: u32,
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
    // Required: a 200 without it is a node error, not an empty wall.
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
/// [`VERIFY_CONCURRENCY`] checks run at once. When nothing could be shown
/// and any row could not be checked, the result is `wall_unchecked`
/// rather than an empty wall. Repeated `(author, id)` pairs are shown once.
pub(crate) async fn parse_feed<F, Fut>(
    body: &str,
    me: &str,
    verify: F,
) -> CommandResult<WallFeedView>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Option<WallPost>, ClientError>> + Send + 'static,
{
    let rows = parse_feed_rows(body)?;
    if rows.is_empty() {
        return Ok(WallFeedView::default());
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
    // Rows that may be fine but could not be shown to be: the check failed,
    // or it found no identity for a post whose signature is good. A resolver
    // pool that cannot reach anyone answers "nothing there", so an outage
    // looks exactly like this.
    let mut unchecked = 0usize;
    while let Some(joined) = checks.join_next().await {
        match joined {
            Ok((i, Ok(Some(post)))) => verified[i] = Some(post),
            Ok((i, Ok(None))) => {
                if WallPost::parse_and_verify(&rows[i].wire).is_some() {
                    unchecked += 1;
                }
            }
            Ok((_, Err(e))) => {
                tracing::debug!("wall post could not be checked: {e}");
                unchecked += 1;
            }
            Err(e) => {
                tracing::debug!("wall post check did not finish: {e}");
                unchecked += 1;
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let shown: Vec<WallPostView> = rows
        .iter()
        .zip(verified)
        .filter_map(|(row, post)| accept(row, post.as_ref()?, me))
        // A node can repeat a row; author and id together name one post.
        .filter(|v| seen.insert((v.author.clone(), v.id.clone())))
        .collect();
    if shown.is_empty() && unchecked > 0 {
        return Err(CommandError::new("wall_unchecked", WALL_UNCHECKED));
    }
    Ok(WallFeedView {
        posts: shown,
        unchecked: u32::try_from(unchecked).unwrap_or(u32::MAX),
    })
}

/// The wire of this identity's post `id` in a feed, or the "already gone"
/// error when it is not there. The wire itself must be that post: a row
/// labelled `id` that carries some other post's wire is not used.
pub(crate) fn find_own_wire(feed: &[FeedRow], me: &str, id: &str) -> CommandResult<String> {
    feed.iter()
        .find(|r| {
            r.id.eq_ignore_ascii_case(id)
                && r.author
                    .rsplit_once('@')
                    .map(|(u, z)| format!("{u}@{}", normalize_zone(z)))
                    .as_deref()
                    == Some(me)
                && WallPost::parse_and_verify(&r.wire).is_some_and(|p| {
                    p.post_id_hex().eq_ignore_ascii_case(id)
                        && format!("{}@{}", p.username, normalize_zone(&p.zone)) == me
                })
        })
        .map(|r| r.wire.clone())
        .ok_or_else(|| CommandError::new("wall_invalid", POST_ALREADY_GONE))
}

fn http() -> CommandResult<reqwest::Client> {
    reqwest::ClientBuilder::new()
        .timeout(WALL_HTTP_TIMEOUT)
        // A redirect could take the request, and the username in it, to a
        // host the user never chose.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| CommandError::new("net", format!("building HTTP client failed: {e}")))
}

/// Body of `GET <base_url><path>?<query>`. `None` on 404 (a node without
/// walls); 429 is "busy"; anything else that is not a success, or no
/// answer at all, is "unreachable".
pub(crate) async fn get(
    base_url: &str,
    path: &str,
    query: &[(&str, &str)],
) -> CommandResult<Option<String>> {
    let resp = http()?
        .get(format!("{base_url}{path}"))
        .query(query)
        .send()
        .await
        .map_err(|_| unreachable())?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(CommandError::new("wall_refused", NODE_BUSY));
    }
    if !status.is_success() {
        return Err(unreachable());
    }
    resp.text().await.map(Some).map_err(|_| unreachable())
}

/// The node's wall policy for `username`; `available: false` on a node
/// without walls.
pub(crate) async fn fetch_policy(base_url: &str, username: &str) -> CommandResult<WallPolicyView> {
    match get(base_url, "/v1/wall/policy", &[("user", username)]).await? {
        Some(body) => parse_policy(&body),
        None => Ok(WallPolicyView::unavailable()),
    }
}

/// The body of the node's feed; `wall_unavailable` on a node without walls.
pub(crate) async fn fetch_feed(base_url: &str) -> CommandResult<String> {
    get(base_url, "/v1/wall", &[])
        .await?
        .ok_or_else(|| CommandError::new("wall_unavailable", NO_WALL))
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
        // `identity` is the local key; the node knows the identity by its
        // network name.
        let (client, name, domain) = {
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
                active.name.clone(),
                active.domain.clone(),
            )
        };
        let publish = state
            .load_identity_config(identity)
            .map_err(CommandError::from)?
            .publish
            .ok_or_else(|| CommandError::new("publish_unconfigured", UNCONFIGURED))?;
        Ok(Self {
            client,
            address: format!("{name}@{}", normalize_zone(&domain)),
            username: name,
            base_url: wall_base_url(&publish)?,
        })
    }

    async fn policy(&self) -> CommandResult<WallPolicyView> {
        fetch_policy(&self.base_url, &self.username).await
    }

    async fn feed_body(&self) -> CommandResult<Option<String>> {
        get(&self.base_url, "/v1/wall", &[]).await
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
/// published identity. `wall_unavailable` on a node without walls.
#[tauri::command]
pub async fn wall_feed(
    identity: String,
    state: State<'_, AppState>,
) -> CommandResult<WallFeedView> {
    let session = WallSession::of(&state, &identity).await?;
    let body = fetch_feed(&session.base_url).await?;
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
    // Limits and who may post are the node's to enforce; it refuses the
    // UPDATE itself, and that refusal is reported as `wall_refused`.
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
        .map_err(wall_delete_error)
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
            tsig_expires_at: None,
        }
    }

    #[test]
    fn wall_base_url_prefers_endpoint() {
        let cfg = publish(Some("https://node.example.org/"));
        assert_eq!(wall_base_url(&cfg).unwrap(), "https://node.example.org");
    }

    #[test]
    fn wall_base_url_falls_back_to_zone() {
        assert_eq!(
            wall_base_url(&publish(None)).unwrap(),
            "https://mesh.example"
        );
        assert_eq!(
            wall_base_url(&publish(Some("  "))).unwrap(),
            "https://mesh.example"
        );
    }

    #[test]
    fn a_bad_saved_endpoint_is_never_used() {
        for bad in [
            "https://\\evil.example",
            "https://user@node.example.org",
            "https:///evil",
            "javascript:alert(1)",
        ] {
            let err = wall_base_url(&publish(Some(bad))).unwrap_err();
            assert_eq!(err.kind, "wall_unreachable", "{bad}");
            assert_eq!(err.message, BAD_SAVED_ENDPOINT, "{bad}");
        }
    }

    #[test]
    fn endpoint_rules() {
        assert_eq!(
            parse_endpoint(" https://Node.Example.org/dmp/ ").unwrap(),
            "https://node.example.org/dmp"
        );
        for (bad, why) in [
            (
                "https://\\evil.example",
                "must not contain backslashes or control characters",
            ),
            (
                "https://node.example.org\\x",
                "must not contain backslashes or control characters",
            ),
            (
                "https://node\texample.org",
                "must not contain backslashes or control characters",
            ),
            (
                "https://user@host.example",
                "must not carry a user name or password",
            ),
            (
                "https://user:pw@host.example",
                "must not carry a user name or password",
            ),
            (
                "https://host.example/?x=1",
                "must not carry a query or fragment",
            ),
            (
                "https://host.example#f",
                "must not carry a query or fragment",
            ),
            ("ftp://host.example", "must start with http:// or https://"),
        ] {
            assert_eq!(parse_endpoint(bad), Err(why), "{bad}");
        }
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
            assert_ne!(err.message, "");
            messages.push(err.message);
        }
        for (i, a) in messages.iter().enumerate() {
            for b in &messages[i + 1..] {
                assert_ne!(a, b, "one sentence per problem");
            }
        }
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
            .unwrap()
            .posts;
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
        .unwrap()
        .posts;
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
        .unwrap()
        .posts;
        assert_eq!(views[0].text, "signed words");
        assert_eq!(views[0].ts, p.ts);
    }

    fn feed_of(rows: &[serde_json::Value]) -> String {
        serde_json::json!({ "zone": "mesh.example", "posts": rows }).to_string()
    }

    #[tokio::test]
    async fn feed_is_unchecked_when_no_identity_could_be_found() {
        // What a resolver outage looks like: every lookup answers "nothing".
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (a, a_wire) = post(&c, 1, "alice", "mesh.example", "x");
        let (b, b_wire) = post(&c, 2, "alice", "mesh.example", "y");
        let body = feed_of(&[
            row(&a, "alice@mesh.example", "mesh.example", &a_wire),
            row(&b, "alice@mesh.example", "mesh.example", &b_wire),
        ]);
        let err = parse_feed(
            &body,
            "me@mesh.example",
            |_wire: String| async move { Ok(None) },
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind, "wall_unchecked");
        assert_eq!(err.message, WALL_UNCHECKED);
        // some checks failed and the rest found nothing: the same
        let first = a_wire.clone();
        let err = parse_feed(&body, "me@mesh.example", move |wire: String| {
            let failed = wire == first;
            async move {
                if failed {
                    Err(ClientError::Net(NetError::NoUsableAnswer))
                } else {
                    Ok(None)
                }
            }
        })
        .await
        .unwrap_err();
        assert_eq!(err.kind, "wall_unchecked");
        // every check failed outright: the same
        let err = parse_feed(&body, "me@mesh.example", |_wire: String| async move {
            Err(ClientError::Net(NetError::NoUsableAnswer))
        })
        .await
        .unwrap_err();
        assert_eq!(err.kind, "wall_unchecked");
    }

    #[tokio::test]
    async fn feed_is_unchecked_when_one_is_unchecked_and_the_rest_are_forged() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (a, a_wire) = post(&c, 1, "alice", "mesh.example", "x");
        let (b, _) = post(&c, 2, "alice", "mesh.example", "y");
        let body = feed_of(&[
            row(&a, "alice@mesh.example", "mesh.example", &a_wire),
            row(
                &b,
                "alice@mesh.example",
                "mesh.example",
                "v=dmp1;t=wall;d=AAAA",
            ),
        ]);
        let err = parse_feed(
            &body,
            "me@mesh.example",
            |_wire: String| async move { Ok(None) },
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind, "wall_unchecked");
    }

    #[tokio::test]
    async fn a_repeated_row_is_shown_once() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (a, a_wire) = post(&c, 1, "alice", "mesh.example", "x");
        let r = row(&a, "alice@mesh.example", "mesh.example", &a_wire);
        let body = feed_of(&[r.clone(), r]);
        let views = parse_feed(&body, "me@mesh.example", |wire: String| async move {
            Ok(WallPost::parse_and_verify(&wire))
        })
        .await
        .unwrap()
        .posts;
        assert_eq!(views.len(), 1);
    }

    #[test]
    fn a_feed_answer_without_posts_is_an_error() {
        let err = parse_feed_rows(r#"{"error":"database unavailable"}"#).unwrap_err();
        assert_eq!(err.kind, "wall_unreachable");
        assert!(
            parse_feed_rows(r#"{"zone":"z","posts":[]}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn feed_of_only_bad_signatures_is_empty_not_unchecked() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (a, _) = post(&c, 1, "alice", "mesh.example", "x");
        let body = feed_of(&[row(
            &a,
            "alice@mesh.example",
            "mesh.example",
            "v=dmp1;t=wall;d=AAAA",
        )]);
        let views = parse_feed(
            &body,
            "me@mesh.example",
            |_wire: String| async move { Ok(None) },
        )
        .await
        .unwrap()
        .posts;
        assert_eq!(views.len(), 0);
        // an empty feed is not unchecked either
        let views = parse_feed(&feed_of(&[]), "me@mesh.example", |_wire: String| async {
            Err(ClientError::Net(NetError::NoUsableAnswer))
        })
        .await
        .unwrap()
        .posts;
        assert_eq!(views.len(), 0);
    }

    #[tokio::test]
    async fn feed_drops_a_row_whose_id_is_not_its_wires() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (a, a_wire) = post(&c, 1, "alice", "mesh.example", "x");
        let (b, b_wire) = post(&c, 2, "alice", "mesh.example", "y");
        let mut relabelled = row(&a, "alice@mesh.example", "mesh.example", &a_wire);
        relabelled["id"] = "ff".repeat(16).into();
        let body = feed_of(&[
            relabelled,
            row(&b, "alice@mesh.example", "mesh.example", &b_wire),
        ]);
        let views = parse_feed(&body, "me@mesh.example", |wire: String| async move {
            Ok(WallPost::parse_and_verify(&wire))
        })
        .await
        .unwrap()
        .posts;
        let ids: Vec<String> = views.iter().map(|v| v.id.clone()).collect();
        assert_eq!(ids, vec![b.post_id_hex()]);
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
        .unwrap()
        .posts;
        assert_eq!(views.len(), 20);
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak <= 8 && peak > 1, "peak concurrency was {peak}");
        // in the order the node sent them (here, oldest first)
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
    fn a_refused_delete_has_its_own_sentence() {
        let err = wall_delete_error(ClientError::Net(NetError::UpdateRejected {
            name: "wall.x".into(),
            server: "192.0.2.1".into(),
            rcode: "REFUSED".into(),
        }));
        assert_eq!(err.kind, "wall_refused");
        assert_eq!(err.message, DELETE_REFUSED);
        let err = wall_delete_error(ClientError::NotYourWallPost);
        assert_eq!(err.kind, "wall_invalid");
    }

    #[test]
    fn delete_refuses_a_row_carrying_another_posts_wire() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (x, _) = post(&c, 1, "me", "mesh.example", "x");
        let (_, other_wire) = post(&c, 2, "me", "mesh.example", "my other post");
        let body = feed_of(&[row(&x, "me@mesh.example", "mesh.example", &other_wire)]);
        let feed = parse_feed_rows(&body).unwrap();
        let err = find_own_wire(&feed, "me@mesh.example", &x.post_id_hex()).unwrap_err();
        assert_eq!(err.message, POST_ALREADY_GONE);
    }

    #[test]
    fn delete_refuses_a_row_labelled_mine_carrying_someone_elses_wire() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        // Same id, row says it is mine, but the wire is signed as alice's.
        let (theirs, theirs_wire) = post(&c, 7, "alice", "mesh.example", "x");
        let body = feed_of(&[row(
            &theirs,
            "me@mesh.example",
            "mesh.example",
            &theirs_wire,
        )]);
        let feed = parse_feed_rows(&body).unwrap();
        let err = find_own_wire(&feed, "me@mesh.example", &theirs.post_id_hex()).unwrap_err();
        assert_eq!(err.message, POST_ALREADY_GONE);
    }

    #[test]
    fn delete_refuses_my_wire_in_a_row_labelled_someone_else() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        // The wire is mine and has the id, but the row says it is alice's.
        let (mine, mine_wire) = post(&c, 8, "me", "mesh.example", "x");
        let body = feed_of(&[row(&mine, "alice@mesh.example", "mesh.example", &mine_wire)]);
        let feed = parse_feed_rows(&body).unwrap();
        let err = find_own_wire(&feed, "me@mesh.example", &mine.post_id_hex()).unwrap_err();
        assert_eq!(err.message, POST_ALREADY_GONE);
    }

    #[tokio::test]
    async fn the_feed_says_how_many_rows_could_not_be_checked() {
        let c = DmpCrypto::from_private_bytes(&[5; 32]).unwrap();
        let (a, a_wire) = post(&c, 1, "alice", "mesh.example", "checked");
        let (b, b_wire) = post(&c, 2, "bob", "mesh.example", "lookup failed");
        let body = feed_of(&[
            row(&a, "alice@mesh.example", "mesh.example", &a_wire),
            row(&b, "bob@mesh.example", "mesh.example", &b_wire),
        ]);
        let unchecked = b_wire.clone();
        let feed = parse_feed(&body, "me@mesh.example", move |wire: String| {
            let lost = wire == unchecked;
            async move {
                if lost {
                    Ok(None)
                } else {
                    Ok(WallPost::parse_and_verify(&wire))
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(feed.posts.len(), 1);
        assert_eq!(feed.unchecked, 1);
    }

    use std::io::{Read, Write};

    /// A one-request-per-connection HTTP server on 127.0.0.1 answering with
    /// `replies` in turn. The handle yields each request line.
    fn serve(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let req = String::from_utf8_lossy(&buf);
                seen.push(req.lines().next().unwrap_or_default().to_string());
                stream.write_all(reply.as_bytes()).unwrap();
            }
            seen
        });
        (base, handle)
    }

    fn reply(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn http_404_is_none_and_errors_are_mapped() {
        let (base, server) = serve(vec![
            reply("404 Not Found", "", r#"{"error":"not found"}"#),
            reply("500 Internal Server Error", "", "{}"),
            reply("429 Too Many Requests", "", "{}"),
            reply("200 OK", "", "body"),
        ]);
        assert_eq!(get(&base, "/v1/wall", &[]).await.unwrap(), None);
        let err = get(&base, "/v1/wall", &[]).await.unwrap_err();
        assert_eq!(
            (err.kind.as_str(), err.message.as_str()),
            ("wall_unreachable", WALL_UNREACHABLE)
        );
        let err = get(&base, "/v1/wall", &[]).await.unwrap_err();
        assert_eq!(
            (err.kind.as_str(), err.message.as_str()),
            ("wall_refused", NODE_BUSY)
        );
        assert_eq!(
            get(&base, "/v1/wall", &[]).await.unwrap().as_deref(),
            Some("body")
        );
        assert_eq!(server.join().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn policy_asks_for_the_user_and_a_404_is_unavailable() {
        let body = r#"{"posting":"open","allowed":true,"max_chars":280,
            "daily_limit":20,"remaining":17}"#;
        let (base, server) = serve(vec![
            reply("200 OK", "Content-Type: application/json\r\n", body),
            reply("404 Not Found", "", r#"{"error":"not found"}"#),
        ]);
        let p = fetch_policy(&base, "alice").await.unwrap();
        assert!(p.available);
        assert_eq!(p.remaining, Some(17));
        let p = fetch_policy(&base, "alice").await.unwrap();
        assert!(!p.available);
        assert_eq!(p.posting, "nobody");
        let seen = server.join().unwrap();
        assert!(
            seen[0].starts_with("GET /v1/wall/policy?user=alice "),
            "request was {:?}",
            seen[0]
        );
    }

    #[tokio::test]
    async fn a_feed_404_is_wall_unavailable() {
        let (base, server) = serve(vec![reply("404 Not Found", "", "{}")]);
        let err = fetch_feed(&base).await.unwrap_err();
        assert_eq!(err.kind, "wall_unavailable");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed() {
        // Not joined: the second reply is only taken if the redirect is followed.
        let (base, _server) = serve(vec![
            reply("302 Found", "Location: /elsewhere\r\n", ""),
            reply("200 OK", "", "followed"),
        ]);
        let err = get(&base, "/v1/wall", &[]).await.unwrap_err();
        assert_eq!(err.kind, "wall_unreachable");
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
