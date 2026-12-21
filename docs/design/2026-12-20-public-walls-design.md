# Public walls: design

> Written before the build. The shipped code differs in places, for example the library keeps no identity cache and the app checks the node address on every use. The code and DNSMeshProtocol#246, dnsmesh-rs#48 and dnsmesh-app#68 are the record of what shipped.

Issue: oscarvalenzuelab/DNSMeshProtocol#78. Spans three repos: DNSMeshProtocol (node),
dnsmesh-rs (library), dnsmesh-app (desktop app).

## Why

The owner wants the network to visibly show activity, like Twitter's public timeline. A
newcomer who opens a node's website should see that people are using DNSMesh, without
installing anything. Today everything on DNSMesh is private and invisible, so the network
looks empty even when it is busy.

## Goals

- A registered user can choose, in the app, to send a message to a contact, a group, or the
  public wall.
- Each node's website shows a public feed anyone can read, with no app and no sign-up.
- The feed shows posts from the whole network (every federated node), not only that node.
- The app shows the same feed.
- Each post is signed with the author's existing identity key, so any reader can verify who
  wrote it.

## Non-goals (first version)

- Following people, recommendations, discovery of who to follow.
- Replies, likes, reposts, threads.
- Images, links previews, attachments. Text only.
- Full post history. The feed is a short window, not an archive.
- A global moderation authority.

## Anti-goals (would make this a failure even if it works)

- Someone posts something private to the world by mistake. Choosing the wall must look
  clearly different from a private send and say "Anyone can read this".
- The wall weakens the private messaging story. Wall posts must share no keys, records or
  code paths with encrypted messages beyond the identity signing key.
- A newcomer lands on a feed full of spam or abuse with no way for the operator to remove it.

## Decisions made by the owner

- Approach 3 (mixed, below).
- Send box offers contact, group or public wall.
- The feed is visible on each node's website and in the app.
- Each website shows posts from the whole network.
- Each node's settings say who on that node may post: everyone registered, a list of named
  users, or nobody. A node set to nobody still shows other nodes' posts (read-only node).
- A post leaves a node's feed when either it is older than the node's time limit, or it
  falls out of the newest N on that node's page. Both values are node settings.

## Calls made by me (correct any)

- Defaults: time limit 30 days, N = 50.
- Removal: the author can delete their own post. Each operator can hide any post, from any
  node, on their own node (a local block list). There is no "delete everywhere".
- Post length up to 280 characters, text only.
- Rate limit: 20 posts per user per day, a node setting.
- Each node keeps other nodes' posts no longer than its own time limit, and never more than
  its own N in the feed.
- The time limit has no 7-day ceiling, because posts are kept outside the general record
  store (see below).

## Approaches considered

1. Everything over DNS. Posts are DNS records, nodes federate over DNS, and the website
   renders from DNS. Stays on protocol; turning DNS records into a web page is awkward.
2. Everything over HTTPS. Posts go to the node's HTTP API, nodes fetch each other's
   `wall.json`, the website reads it. Simplest, but the wall is no longer DNSMesh; it is a
   web feature beside it.
3. Mixed (chosen). Posting and federation over DNS, reusing today's registration, TSIG
   authorization and owner-name rule, with every post verifiable from the author's public
   identity record. The node additionally serves a read-only feed over its existing HTTP
   server for the website. Keeps the wall on protocol and the website simple, at slightly
   more work than 2.

## How it works

### Posting

- The app signs a wall record with the user's Ed25519 identity key and publishes it with a
  DNS UPDATE to the user's home node, authorized by the same TSIG key that publishes the
  identity record today.
- Record name: under the author's own owner name on the home zone, so the existing
  "a key may only write under its own names" rule authorizes it with no new auth path. The
  exact label layout (e.g. `wall-<id>.<user>.<zone>`) is left to the builder, but must fall
  inside the user's existing `allowed_suffixes`.
- Wire content (TXT): versioned, like other DMP records. It carries at least the author
  identity reference, a timestamp, the text, and the Ed25519 signature over all of them.
  It must fit the node's `max_value_bytes`; 280 characters of UTF-8 plus the header and
  signature does.
- The node refuses the write if the node's posting policy (everyone / list / nobody) does
  not allow this user, if the user is over the rate limit, or if the text is over the
  length limit. The refusal reason reaches the app as a plain sentence.
- Deleting: the author removes the record with an UPDATE delete of their own value (never a
  whole-name delete; see #243).

### Federation

- Each node publishes a feed index in its zone listing its own recent wall posts, like the
  existing `_dnsmesh-seen` / heartbeat records (the builder picks the name, e.g.
  `_dnsmesh-wall.<zone>`).
- Each node's heartbeat worker (or a sibling worker on the same schedule) reads the feed
  index of every node it already federates with, fetches the posts, verifies each signature
  against the author's published identity key, and keeps the valid ones.
- Posts that fail verification, are future-dated, are older than the local time limit, or
  are on the local block list are dropped.
- Federation reuses the peer list the node already has. No new peer discovery.

### Reading

- Website: the node's HTTP server (the one that already serves `/`) gets a public feed page
  (HTML, server-rendered like the existing root page) and a read-only JSON endpoint for the
  same data. Both show the newest N posts across the network, newest first, each with
  author (`user@node`), time, text, and the node it came from. No login. Read-only.
- App: a "Public" view reads the feed. Whether the app reads the JSON endpoint or the DNS
  records directly is left to the builder; either way the app re-verifies signatures.

### Operator settings (node)

- Posting policy: `everyone` / `list` (with the list of usernames) / `nobody`.
- Time limit (default 30 days) and feed size N (default 50).
- Rate limit per user per day (default 20) and max length (default 280).
- Block list: post IDs or authors hidden on this node.
- Env-var names follow the node's existing `DMP_*` convention.

## Constraints

- Ubuntu 24.04+, Python 3.11+ for the node (current install rules).
- Must not change the wire or behaviour of existing private messages, identities or groups.
- Older apps and older nodes must keep working: a node without wall support simply has no
  feed index; an app without wall support never sees wall records.
- Public is public: the threat model doc must say that reading a wall over DNS reveals to
  the reader's resolver which walls they read, and that wall posts are not encrypted.

## Settled after the builder check (my calls, correct any)

- **Storage and lifetime.** Records written by DNS UPDATE are deleted when their TTL ends,
  and TTLs are capped at 7 days (`dmp/server/dns_server.py:79`, `:616`;
  `dmp/storage/sqlite_store.py:231`). So wall posts do not live in the general record store.
  The node keeps them in their own table, whose only expiry rules are the node's time limit
  and newest-N. The node serves them in DNS with a short TTL (about 5 minutes), so an
  author's delete or an operator's hide reaches resolvers quickly.
- **"Whole network" means every node this node federates with directly**, using the
  existing peer list. That list is capped at 25 zones (`heartbeat_worker.py:73`), which
  today is the whole network (three nodes). Nodes do not pass on each other's posts. If the
  network grows past 25 nodes, relaying is a separate decision.
- **Refusals.** DNS UPDATE refusals carry only a status code, and changing that reply would
  affect older apps. So the node publishes its posting policy, length and rate limits on a
  small read-only HTTP endpoint. The app reads it before showing the wall option: greyed
  out with a sentence when this user may not post, and a live character count. If a write
  is still refused, the app maps the status code to a plain sentence.
- **The app reads the feed from its home node's JSON endpoint**, not straight from DNS, so
  the operator's block list applies in the app as on the website. The app still verifies
  each signature. A post the operator hides is also dropped from that node's feed index, so
  other nodes stop picking it up from there.

## Left to the builder

- Exact record names and wire layout, within the rules above.
- How the app's "Public" view is laid out, within the existing app style.
- Release order across the three repos (library first, then node, then app is likely).

## Open questions for the owner

None at the time of writing. The builder check may add some.
