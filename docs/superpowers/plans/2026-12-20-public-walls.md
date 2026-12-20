# Public walls Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Registered users post short signed public text to a wall; every node shows a feed of the whole (directly federated) network on its website and in the app.

**Architecture:** Posts are signed TXT records written by DNS UPDATE under the author's own name, `wall.id-<hash16>.<zone>`, using the existing TSIG keys. The node diverts those writes into its own wall table (no 7-day TTL), serves them back in DNS with a 300s TTL, and publishes its local posts at `_dnsmesh-wall.<zone>`. A wall worker reads that name from each peer the heartbeat worker already harvests. The node serves `/v1/wall`, `/v1/wall/policy` and a `/wall` page. The library signs, publishes, deletes and verifies posts. The app adds a Public view and a "Public wall" entry in the new-chat picker.

**Tech Stack:** Python 3.10+ node (dnspython, sqlite3, stdlib http.server); Rust library (ed25519-dalek 2, tokio); Tauri 2 + Svelte app (reqwest 0.12).

**Spec:** `docs/superpowers/specs/2026-12-20-public-walls-design.md` (this repo, branch `docs/78-public-walls-design`).

## Global Constraints

- Three repos, built in this order: node (DNSMeshProtocol), library (dnsmesh-rs), app (dnsmesh-app). One branch and one PR per repo. Each PR cites `oscarvalenzuelab/DNSMeshProtocol#78`.
- Do not change the wire or behaviour of existing private messages, identities, prekeys or groups. Older apps and nodes keep working: a node without wall support has no `_dnsmesh-wall` record; an app without it never reads wall names.
- Wall posts share nothing with encrypted messaging except the Ed25519 identity signing key.
- Defaults (all node settings): time limit 30 days (2592000 s), feed size 50, 20 posts per user per day, 280 characters, posting policy `everyone`.
- "Characters" means Unicode scalar values everywhere: Python `len(str)`, Rust `chars().count()`, JS `[...text].length`. Never JS `.length`.
- Text only: reject control characters other than `\n`; reject empty or whitespace-only text.
- Clock tolerance for a post's timestamp: 300 s into the future.
- Served DNS TTL for wall names: 300 s.
- Env vars use the node's `DMP_` prefix (see Task N3).
- No AI attribution or tool names in commits, PRs, comments. Plain short PR text. Stage files by name.
- Node suite: `pytest --ignore=tests/test_docker_integration.py -q` plus `black --check dmp tests`. Library and app cargo runs happen on alkapro only, one cargo job at a time.

## Review Focus

1. Post text containing `<script>`, quotes or `&` must show as literal text on `/wall` and in the app, never as markup. Test in N6 (`test_wall_page_escapes_text`); the app renders with Svelte text interpolation only, never `{@html}` (A3 step).
2. Emoji and accented text at exactly 280 characters is accepted everywhere and 281 is refused everywhere, including the app's counter. Tests in N1, L1 and A2.
3. A user whose clock is a few minutes ahead: within 300 s the post is accepted; beyond it the node refuses and the app shows a sentence, not a raw rcode. Tests in N4 and A1.
4. A peer serving garbage in `_dnsmesh-wall` (bad base64, wrong signature, posts claiming another zone, a key that does not match the author's identity record) is skipped post by post and never stops the worker. Test in N5.
5. An author deletes a post peers already copied: peers drop it on their next fetch, but a post that merely fell off the origin's index because it is older than everything in it stays. Test in N5.

---

## Part 1: Node (DNSMeshProtocol)

Worktree: `git -C ~/Projects/oscarvalenzuelab/DNSMeshProtocol fetch -q origin && git -C ~/Projects/oscarvalenzuelab/DNSMeshProtocol worktree add -b feat/78-public-walls ../DNSMeshProtocol-walls origin/main`. Run pytest with `PYTHONPATH=$PWD`.

### Task N1: Wall post wire format

**Files:**
- Create: `dmp/core/wall.py`
- Create: `tests/test_wall_wire.py`
- Create: `tests/vectors/wall_v1.json`

**Interfaces:**
- Produces:
  - `RECORD_PREFIX = "v=dmp1;t=wall;d="`, `MAGIC = b"DMPWL01"`, `MAX_CHARS_HARD = 1000` (wire-level ceiling; the node's policy limit is lower).
  - `@dataclass(frozen=True) class WallPost: post_id: bytes (16) ; ts: int ; username: str ; zone: str ; ed25519_spk: bytes (32) ; text: str`
  - `WallPost.to_body_bytes() -> bytes`, `WallPost.from_body_bytes(b: bytes) -> WallPost` (raises `ValueError`)
  - `WallPost.sign(crypto: DMPCrypto) -> str` (prefix + base64(body ‖ sig64))
  - `WallPost.parse_and_verify(wire: str) -> Optional[WallPost]` (signature checked against the embedded `ed25519_spk` only)
  - `WallPost.post_id_hex -> str`, `WallPost.author -> str` (`f"{username}@{zone}"`)
  - `wall_rrset_name(username: str, zone: str) -> str` = `"wall." + identity_domain(username, zone)`
  - `wall_index_name(zone: str) -> str` = `f"_dnsmesh-wall.{zone}"`
  - `text_problem(text: str, max_chars: int) -> Optional[str]` returning `"empty"`, `"too_long"`, `"control_chars"` or `None`.

Body layout, all integers big-endian, then a 64-byte Ed25519 signature over the body:

```
MAGIC(7) | post_id(16) | ts u64(8) | ulen u8 | username utf8 | zlen u8 | zone utf8 (lowercase, no trailing dot) | spk(32) | tlen u16 | text utf8
```

`from_body_bytes` rejects: wrong magic, trailing bytes, any length running past the end, non-UTF-8, `tlen` over `MAX_CHARS_HARD*4`.

- [ ] **Step 1: Write the failing tests** in `tests/test_wall_wire.py`:
  - `test_round_trip_sign_and_verify`: sign a post, `parse_and_verify` returns an equal `WallPost`.
  - `test_tampered_text_fails_verify`: flip one byte of the text inside the base64 body, expect `None`.
  - `test_wrong_prefix_and_bad_base64_return_none`: `"v=dmp1;t=identity;d=..."` and `RECORD_PREFIX + "!!!"` both give `None`.
  - `test_trailing_bytes_rejected`: body plus one extra byte raises `ValueError` in `from_body_bytes`.
  - `test_text_problem_counts_characters`: `text_problem("é"*280, 280) is None`, `text_problem("😀"*280, 280) is None`, `text_problem("😀"*281, 280) == "too_long"`, `text_problem("  \n ", 280) == "empty"`, `text_problem("a\x07b", 280) == "control_chars"`, `text_problem("line1\nline2", 280) is None`.
  - `test_wall_rrset_name`: `wall_rrset_name("alice", "example.com") == "wall." + identity_domain("alice", "example.com")`.
  - `test_vector_file_matches`: load `tests/vectors/wall_v1.json` (`{"seed_hex", "post": {...}, "wire"}`), rebuild the crypto from the seed, sign, and assert the wire equals the file's `wire` byte for byte; `parse_and_verify(file wire)` returns the post.
- [ ] **Step 2: Run** `PYTHONPATH=$PWD pytest tests/test_wall_wire.py -q`. Expected: fails on import of `dmp.core.wall`.
- [ ] **Step 3: Implement `dmp/core/wall.py`** following `dmp/core/identity.py` (`sign`, `parse_and_verify`) and `DMPCrypto.sign_data` / `DMPCrypto.verify_signature`. Generate `tests/vectors/wall_v1.json` once with a fixed 32-byte seed (`"11"*32`), post_id `bytes(range(16))`, ts `1766188800`, username `alice`, zone `example.com`, text `"héllo wall 😀"`. Ed25519 is deterministic, so the wire is stable.
- [ ] **Step 4: Run** the same command. Expected: 7 passed.
- [ ] **Step 5: Commit** `git add dmp/core/wall.py tests/test_wall_wire.py tests/vectors/wall_v1.json && git commit -m "Add the signed wall post record"`

### Task N2: Wall store

**Files:**
- Create: `dmp/server/wall_store.py`
- Create: `tests/test_wall_store.py`

**Interfaces:**
- Consumes: `WallPost` (N1).
- Produces:
  - `class WallStore: __init__(self, db_path: str, *, max_age_seconds: int, feed_size: int, blocklist_path: Optional[str] = None)`. Own sqlite file, house pattern from `dmp/server/heartbeat_store.py` (`threading.Lock`, WAL, `_migrate` stamping `user_version`).
  - `add_local(post: WallPost, wire: str, now: int) -> None` (idempotent on `post_id`)
  - `delete_local(author_username: str, wire: str) -> bool` (only deletes a local post whose wire matches and whose author matches)
  - `ingest_remote(origin_zone: str, posts: list[tuple[WallPost, str]], now: int) -> int` (returns rows added; applies the absence rule below)
  - `count_local_since(username: str, since: int) -> int`
  - `list_feed(now: int) -> list[WallRow]` (newest first, not blocked, at most `feed_size`)
  - `local_wires_for(username: str, now: int) -> list[str]`
  - `index_wires(now: int, byte_budget: int = 48000) -> list[str]` (local posts only, newest first, not blocked, at most `feed_size`, stop before the total wire length passes `byte_budget`)
  - `sweep(now: int) -> int` (deletes posts older than `max_age_seconds`, then keeps only the newest `feed_size` overall; reloads the block list)
  - `is_blocked(post: WallPost) -> bool`
  - `close() -> None`
  - `@dataclass(frozen=True) class WallRow: post_id: str ; author: str ; origin: str ; ts: int ; text: str ; wire: str ; local: bool`

Table `posts(post_id TEXT PRIMARY KEY, username TEXT, zone TEXT, origin TEXT, ts INTEGER, text TEXT, wire TEXT, received_at INTEGER, local INTEGER)`.

Block list file: one entry per line, `#` comments; an entry is either a 32-hex post id or `author:<user>@<zone>`. Missing file means empty list. Re-read on every `sweep` and at construction.

Absence rule in `ingest_remote`: after adding, delete every stored non-local post from `origin_zone` whose `ts` is greater than or equal to the oldest `ts` in the incoming list and whose id is not in the incoming list. An empty incoming list deletes nothing.

- [ ] **Step 1: Write the failing tests** (`tmp_path` sqlite; posts signed with a fixed crypto):
  - `test_add_local_is_idempotent`: add the same post twice; `list_feed` has one row.
  - `test_feed_drops_posts_older_than_max_age`: `max_age_seconds=100`; a post at `ts=now-101` is gone after `sweep(now)`, one at `now-99` stays.
  - `test_feed_keeps_newest_n`: `feed_size=3`, add 5; after `sweep`, `list_feed` returns the 3 newest by `ts`, newest first.
  - `test_blocked_post_and_author_hidden`: write a block list with one post id and `author:bob@peer.test`; neither appears in `list_feed` nor `index_wires`; after the block line is removed and `sweep` runs, the post id one returns.
  - `test_reingest_of_blocked_post_stays_hidden`: block a remote post id, `ingest_remote` it again, not in `list_feed`.
  - `test_index_is_local_only_and_byte_bounded`: one local, one remote post; `index_wires` returns only the local wire; with `byte_budget` smaller than two wires, only the newest is returned.
  - `test_delete_local_checks_author`: `delete_local("mallory", wire_of_alice)` returns False and the post stays; `delete_local("alice", wire)` returns True.
  - `test_count_local_since`: three posts by alice at `now-10`, `now-5`, `now-90000`; `count_local_since("alice", now-86400) == 2`.
  - `test_absence_rule_removes_deleted_keeps_older`: ingest posts A(ts 100), B(200), C(300) from `peer.test`; then ingest only A and C: B is gone. Then ingest only C (A fell off the end): A stays, because 100 < 300.
- [ ] **Step 2: Run** `PYTHONPATH=$PWD pytest tests/test_wall_store.py -q`. Expected: import error.
- [ ] **Step 3: Implement `dmp/server/wall_store.py`.**
- [ ] **Step 4: Run** the same command. Expected: 9 passed.
- [ ] **Step 5: Commit** `git add dmp/server/wall_store.py tests/test_wall_store.py && git commit -m "Store wall posts outside the expiring record store"`

### Task N3: Wall settings and posting policy

**Files:**
- Create: `dmp/server/wall_policy.py`
- Modify: `dmp/server/node.py` (`DMPNodeConfig` near :695, `from_env` near :812-921)
- Test: `tests/test_wall_policy.py`

**Interfaces:**
- Produces:
  - `@dataclass(frozen=True) class WallPolicy: posting: str ("everyone"|"list"|"nobody") ; posters: frozenset[str] (lowercase usernames) ; max_chars: int ; daily_limit: int ; max_age_seconds: int ; feed_size: int`
  - `WallPolicy.may_post(username: str) -> bool`
  - `WallPolicy.from_env(environ: Mapping[str,str]) -> WallPolicy` (raises `ValueError` naming the variable on a bad value)
  - `WallPolicy.public_dict(username: Optional[str], used_today: Optional[int]) -> dict` with keys `posting, allowed, max_chars, daily_limit, remaining, max_age_seconds, feed_size`; `allowed` and `remaining` are `None` when `username` is `None`.
  - `DMPNodeConfig` gains `wall_policy: WallPolicy`, `wall_db_path: str`, `wall_blocklist_path: Optional[str]`.

Env vars: `DMP_WALL_POSTING` (default `everyone`), `DMP_WALL_POSTERS` (comma list), `DMP_WALL_MAX_CHARS` (280), `DMP_WALL_DAILY_LIMIT` (20), `DMP_WALL_MAX_AGE_SECONDS` (2592000), `DMP_WALL_FEED_SIZE` (50), `DMP_WALL_DB_PATH` (default beside the heartbeat db, same helper style as `node.py:431-433`), `DMP_WALL_BLOCKLIST_PATH` (unset).

- [ ] **Step 1: Write the failing tests:** `test_defaults` (all six defaults above); `test_list_policy` (`posting=list`, posters `Alice, bob` → `may_post("alice")` and `may_post("BOB")` True, `may_post("carol")` False); `test_nobody_policy_refuses_everyone`; `test_bad_values_name_the_variable` (`DMP_WALL_POSTING=sometimes` and `DMP_WALL_FEED_SIZE=0` each raise `ValueError` whose message contains the variable name); `test_public_dict_remaining` (limit 20, used 3 → `remaining == 17`, `allowed is True`; unknown user → `allowed` and `remaining` None); `test_node_config_reads_wall_env` (`DMPNodeConfig.from_env()` under `monkeypatch.setenv("DMP_WALL_FEED_SIZE","10")` gives `wall_policy.feed_size == 10`).
- [ ] **Step 2: Run** `PYTHONPATH=$PWD pytest tests/test_wall_policy.py -q`. Expected: import error.
- [ ] **Step 3: Implement** `wall_policy.py` and the three config fields.
- [ ] **Step 4: Run** the same command. Expected: 6 passed.
- [ ] **Step 5: Commit** `git add dmp/server/wall_policy.py dmp/server/node.py tests/test_wall_policy.py && git commit -m "Add wall settings to the node configuration"`

### Task N4: DNS UPDATE and query hooks

**Files:**
- Modify: `dmp/server/dns_server.py` (`_build_update_response` :474, `_build_response` :319-453, `DMPDnsServer.__init__` :1469, `_server_kwargs` :1595, `_ThreadingUDPServer.__init__` :1228, `_ThreadingTCPServer.__init__` :1346)
- Test: `tests/test_wall_dns.py`

**Interfaces:**
- Consumes: `WallStore` (N2), `WallPolicy` (N3), `WallPost` and `wall_rrset_name`, `wall_index_name` (N1), `TSIGKey.subject` / `.registered_spk` via `self.server.tsig_keystore.get(key_name.to_text())`.
- Produces: new server attributes `wall_store: Optional[WallStore]`, `wall_policy: Optional[WallPolicy]`, `wall_ttl: int = 300`; `is_wall_owner(owner: str, zone: str) -> bool` (owner is `wall.id-<16 hex>.<zone>`).

UPDATE rules, applied only when `wall_store` is set:
- A packet mixing wall and non-wall owners is REFUSED.
- Wall ops skip the general per-name count cap (`_existing_count`) and the general writer; `max_value_bytes` and TSIG authorization still apply exactly as today (authorizer first).
- Each wall op must have a TSIG key with a non-empty `subject` and `registered_spk`, else REFUSED.
- Add: parse with `WallPost.parse_and_verify`; REFUSED when it fails, when `post.ed25519_spk.hex() != key.registered_spk`, when `post.username != subject local part (lowercased)`, when `post.zone != served zone`, when `owner != wall_rrset_name(post.username, zone)`, when `post.ts > now + 300` or `post.ts < now - max_age_seconds`, when `policy.may_post` is False, when `text_problem(post.text, policy.max_chars)` is not None, or when `count_local_since(username, now-86400) >= daily_limit`.
- Delete one value: `delete_local(username, value)`; a delete of the whole name (class ANY) is REFUSED for wall owners.
- All ops in the packet are checked before any is applied; one refusal refuses the packet.

Query rules: before `reader.query_txt_record` (:439), when `wall_store` is set and `qname` is `wall_index_name(zone)` answer `index_wires(now)`; when `is_wall_owner(qname)` answer `local_wires_for(username)` where the username is recovered by matching the owner against `wall_rrset_name` of the store's known local authors (store method `local_author_for_owner(owner) -> Optional[str]`, add it to `WallStore` in this task with a test); both use `wall_ttl`. Empty answer gives the usual NXDOMAIN plus SOA. Wall names never fall through to the general store.

- [ ] **Step 1: Write the failing tests**, using the in-process UPDATE helpers from `tests/test_dns_update_writer.py` (`keystore`, `record_store`, `_start_server`, `_mint_key` with a subject and `registered_spk`):
  - `test_post_accepted_and_served_with_300_ttl`: signed post by alice, UPDATE add to `wall_rrset_name`, NOERROR; a TXT query for that name returns the wire with TTL 300; `_dnsmesh-wall.<zone>` returns it too.
  - `test_post_with_other_users_key_refused`: wire signed by bob's key sent with alice's TSIG key: REFUSED, nothing stored.
  - `test_future_post_refused_beyond_skew`: `ts=now+299` NOERROR, `ts=now+301` REFUSED.
  - `test_policy_nobody_refuses` and `test_policy_list_refuses_unlisted`.
  - `test_daily_limit`: `daily_limit=2`, third post REFUSED.
  - `test_too_long_refused`: 281 emoji REFUSED, 280 NOERROR.
  - `test_delete_one_value_removes_post` and `test_delete_whole_wall_name_refused`.
  - `test_mixed_packet_refused`: one wall add plus one `id-...` add: REFUSED and neither stored.
  - `test_wall_names_bypass_general_store`: after a post, the general `record_store.query_txt_record(owner)` is empty.
  - `test_without_wall_store_behaviour_unchanged`: server built without `wall_store`; the same UPDATE goes to the general store as today.
- [ ] **Step 2: Run** `PYTHONPATH=$PWD pytest tests/test_wall_dns.py -q`. Expected: failures (no `wall_store` kwarg).
- [ ] **Step 3: Implement** the hooks and thread the three attributes through all four constructors.
- [ ] **Step 4: Run** the same command, then `PYTHONPATH=$PWD pytest tests/test_dns_server.py tests/test_dns_update_writer.py tests/test_tsig_keystore.py -q`. Expected: all pass.
- [ ] **Step 5: Commit** `git add dmp/server/dns_server.py dmp/server/wall_store.py tests/test_wall_dns.py && git commit -m "Accept wall posts by DNS UPDATE and serve them back"`

### Task N5: Federation worker and node wiring

**Files:**
- Create: `dmp/server/wall_worker.py`
- Modify: `dmp/server/node.py` (construct store and worker near the heartbeat wiring :1159-1227, pass `wall_store`/`wall_policy` into `DMPDnsServer` and `DMPHttpApi`, stop the worker and close the store in `DMPNode.stop` :1670-1685)
- Test: `tests/test_wall_worker.py`

**Interfaces:**
- Consumes: `WallStore.ingest_remote`, `WallStore.sweep` (N2); `WallPost.parse_and_verify`, `wall_index_name` (N1); `IdentityRecord.parse_and_verify` and `identity_domain` (`dmp/core/identity.py:76,221`); a `DNSRecordReader` (same one the heartbeat worker uses, `node.py:134`); a zones provider `Callable[[], list[str]]`.
- Produces: `class WallWorker: __init__(self, store: WallStore, reader, zones_provider: Callable[[], list[str]], *, own_zone: str, interval_seconds: int = 300, identity_cache_seconds: int = 3600)`; `tick_once(now: Optional[int] = None) -> int`; `start()`; `stop(timeout: float = 5.0)`.

Per tick: `sweep(now)`; for each zone from `zones_provider()` (excluding `own_zone`): read `_dnsmesh-wall.<zone>`; for each value, `parse_and_verify`; drop it unless `post.zone == zone`, `post.ts <= now + 300`, and `post.ed25519_spk` equals the `ed25519_spk` of the identity record at `identity_domain(post.username, zone)` (cached per author for `identity_cache_seconds`); then `ingest_remote(zone, kept, now)`. Any exception for one zone is logged and the loop moves on. The zones provider in `node.py` is the heartbeat worker's `_build_seed_zones` (make it public as `seed_zones()`, keep the old name as an alias).

- [ ] **Step 1: Write the failing tests** with an in-memory reader fake holding TXT values by name:
  - `test_ingests_valid_peer_posts`: peer zone serves an identity record and two signed posts; after `tick_once`, `list_feed` has both with `origin == "peer.test"`.
  - `test_skips_garbage_but_keeps_good`: index holds `"junk"`, a bad base64 wire, a post signed by a key that does not match the identity record, a post whose `zone` is `other.test`, and one good post: only the good post is stored, no exception.
  - `test_one_failing_zone_does_not_stop_others`: reader raises for `bad.test`; `good.test` posts are still ingested.
  - `test_author_delete_propagates`: tick with posts A, B, C; then the peer serves only A and C; next tick, B is gone.
  - `test_identity_lookup_cached`: two posts by one author cost one identity query (count reader calls).
  - `test_node_stop_stops_wall_worker`: start a `DMPNode` with the `node` fixture from `tests/test_node.py`; after `stop()` the worker thread is not alive.
- [ ] **Step 2: Run** `PYTHONPATH=$PWD pytest tests/test_wall_worker.py -q`. Expected: import error.
- [ ] **Step 3: Implement** `wall_worker.py` and the node wiring.
- [ ] **Step 4: Run** `PYTHONPATH=$PWD pytest tests/test_wall_worker.py tests/test_heartbeat_worker.py tests/test_node.py -q`. Expected: all pass.
- [ ] **Step 5: Commit** `git add dmp/server/wall_worker.py dmp/server/heartbeat_worker.py dmp/server/node.py tests/test_wall_worker.py && git commit -m "Fetch wall posts from the nodes this node already harvests"`

### Task N6: HTTP feed, policy and wall page

**Files:**
- Modify: `dmp/server/http_api.py` (`_handle_get` :273, root page :440-707, server attributes :1516-1560, `DMPHttpApi.__init__` :1628 and `start` :1786-1812)
- Create: `dmp/server/wall_html.py`
- Test: `tests/test_wall_http.py`

**Interfaces:**
- Consumes: `WallStore.list_feed`, `count_local_since` (N2); `WallPolicy.public_dict` (N3).
- Produces (public, no auth, per-IP `_check_rate_limit`):
  - `GET /v1/wall` → `200 {"zone": str, "posts": [{"id","author","origin","ts","text","wire"}]}` newest first; `Cache-Control: public, max-age=30`.
  - `GET /v1/wall/policy[?user=<username>]` → `200 WallPolicy.public_dict(...)`.
  - `GET /wall` → HTML page rendering the same posts; every author and text passes through `html.escape(..., quote=True)`; newlines become `<br>` after escaping.
  - Without a wall store all three return `404 {"error":"not found"}`.
  - The root page gains one link "Public wall" to `/wall`.
  - `render_wall_page(rows: list[WallRow], *, zone: str, now: int) -> str` in `wall_html.py`.

- [ ] **Step 1: Write the failing tests** using the `api_store` fixture style from `tests/test_http_api.py`:
  - `test_wall_json_lists_posts_newest_first`.
  - `test_wall_policy_for_user` (`?user=alice` after one post today: `remaining == daily_limit - 1`, `allowed is True`); `test_wall_policy_without_user` (`allowed is None`).
  - `test_wall_page_escapes_text`: text `<script>alert(1)</script> & "q"`; the page contains `&lt;script&gt;` and not `<script>alert`.
  - `test_wall_page_keeps_line_breaks`: `"a\nb"` renders `a<br>b`.
  - `test_wall_routes_404_without_store`.
  - `test_root_links_to_wall`.
- [ ] **Step 2: Run** `PYTHONPATH=$PWD pytest tests/test_wall_http.py -q`. Expected: failures (404s).
- [ ] **Step 3: Implement** the routes, `wall_html.py`, and the store/policy plumbing.
- [ ] **Step 4: Run** `PYTHONPATH=$PWD pytest tests/test_wall_http.py tests/test_http_api.py -q`. Expected: all pass.
- [ ] **Step 5: Commit** `git add dmp/server/http_api.py dmp/server/wall_html.py tests/test_wall_http.py && git commit -m "Serve the public wall feed, its rules and a page"`

### Task N7: End-to-end check, docs, full suite

**Files:**
- Test: `tests/test_wall_e2e.py`
- Modify: `docs/protocol/threat-model.md`
- Create: `docs/guide/public-wall.md` (operator settings: the eight env vars with defaults, the block list format, what "nobody" means)

- [ ] **Step 1: Write the failing test** `test_post_reaches_feed_end_to_end`: start a `DMPNode` (tmp_path, registration TSIG key minted for alice), send a signed post by DNS UPDATE over TCP, then `GET /v1/wall` contains it and a TXT query for `_dnsmesh-wall.<zone>` returns it.
- [ ] **Step 2: Run** it. Expected: passes only if N4–N6 are wired in `DMPNode`; fix wiring if it fails.
- [ ] **Step 3: Docs.** Threat model: wall posts are public and unencrypted; reading a wall over DNS shows the reader's resolver which walls they read; a node operator can hide but not delete posts elsewhere; the absence rule means an origin operator's hide spreads to peers. Operator guide as listed.
- [ ] **Step 4: Run** `PYTHONPATH=$PWD pytest --ignore=tests/test_docker_integration.py -q > $CLAUDE_JOB_DIR/tmp/walls-node.log 2>&1; echo EXIT=$?` and `black --check dmp tests`. Expected: `EXIT=0`, black clean. Quote the passed/skipped line.
- [ ] **Step 5: Commit** `git add tests/test_wall_e2e.py docs/protocol/threat-model.md docs/guide/public-wall.md && git commit -m "Document the public wall and check it end to end"`, push, open the PR.

---

## Part 2: Library (dnsmesh-rs)

Worktree from fresh `origin/main` as `../dnsmesh-rs-walls`, branch `feat/78-public-walls`. Cargo on alkapro only.

### Task L1: Wall record in dnsmesh-core

**Files:**
- Create: `crates/dnsmesh-core/src/wall.rs`; Modify: `crates/dnsmesh-core/src/lib.rs` (export)
- Create: `crates/dnsmesh-core/tests/interop_wall.rs`, copy `tests/vectors/wall_v1.json` from the node repo to `crates/dnsmesh-core/tests/interop/vectors/wall_v1.json`

**Interfaces:**
- Consumes: the N1 layout and vector, byte for byte.
- Produces:
  - `pub const RECORD_PREFIX: &str = "v=dmp1;t=wall;d=";`
  - `pub struct WallPost { pub post_id: [u8; 16], pub ts: u64, pub username: String, pub zone: String, pub ed25519_spk: [u8; 32], pub text: String }`
  - `WallPost::to_body_bytes(&self) -> Vec<u8>`, `WallPost::from_body_bytes(&[u8]) -> Result<Self, CoreError>` (use the crate's existing error type)
  - `WallPost::sign(&self, crypto: &DmpCrypto) -> Result<String, CoreError>`
  - `WallPost::parse_and_verify(wire: &str) -> Option<WallPost>`
  - `WallPost::post_id_hex(&self) -> String`
  - `pub fn wall_rrset_name(username: &str, zone: &str) -> String` (`"wall." + identity_domain(..)`)
  - `pub fn wall_text_problem(text: &str, max_chars: usize) -> Option<WallTextProblem>` with `enum WallTextProblem { Empty, TooLong, ControlChars }`

- [ ] **Step 1: Write the failing tests:** inline unit tests mirroring N1 (`round_trip`, `tampered_text_fails`, `wrong_prefix_none`, `trailing_bytes_rejected`, `text_problem_counts_chars` with the same é/😀 280/281 cases); `interop_wall.rs`: parse the vector wire, verify, re-sign from the seed and assert identical wire.
- [ ] **Step 2: Run** `cargo test -p dnsmesh-core wall`. Expected: compile failure.
- [ ] **Step 3: Implement** following `identity.rs` (`sign` :298, `parse_and_verify` :312) with `verify_strict`.
- [ ] **Step 4: Run** `cargo test -p dnsmesh-core`. Expected: all pass.
- [ ] **Step 5: Commit** `git add crates/dnsmesh-core/src/wall.rs crates/dnsmesh-core/src/lib.rs crates/dnsmesh-core/tests/interop_wall.rs crates/dnsmesh-core/tests/interop/vectors/wall_v1.json && git commit -m "Add the signed wall post record"`

### Task L2: Publish, delete and verify in dnsmesh-client

**Files:**
- Create: `crates/dnsmesh-client/src/wall.rs`; Modify: `crates/dnsmesh-client/src/lib.rs`, `crates/dnsmesh-client/src/error.rs`
- Test: inline tests plus `crates/dnsmesh-client/tests/end_to_end_inmemory.rs` (one new test)

**Interfaces:**
- Consumes: `WallPost`, `wall_rrset_name`, `wall_text_problem` (L1); `DnsRecordWriter::publish_txt_record` / `delete_txt_record(name, Some(value))`; `DnsRecordReader::query_txt_record`; `IdentityRecord::parse_and_verify`, `identity_domain`.
- Produces:
  - `pub const WALL_TTL_SECONDS: u32 = 300;`
  - `impl DmpClient { pub async fn publish_wall_post(&self, text: &str, max_chars: usize) -> Result<(WallPost, String), ClientError> }` (random post_id, `ts` = now, signs with the client's own key, publishes to `wall_rrset_name(username, domain)`; returns post and wire)
  - `pub async fn delete_wall_post(&self, wire: &str) -> Result<(), ClientError>` (refuses with `ClientError::NotYourWallPost` unless the wire parses and its username and spk are this client's)
  - `pub async fn verify_wall_post(&self, wire: &str) -> Result<Option<WallPost>, ClientError>` (signature, then identity cross-check at `identity_domain(username, zone)`; per-client cache of author spk for 1 hour; `Ok(None)` for any invalid post)
  - `ClientError::InvalidWallPost(WallTextProblem)`, `ClientError::NotYourWallPost`

- [ ] **Step 1: Write the failing tests** (inline, `InMemoryDnsStore`, `make_client` style from `publish.rs:110-166`):
  - `publish_then_read_back`: after `publish_wall_post("hi", 280)`, the store holds the wire at `wall_rrset_name`.
  - `publish_rejects_too_long_and_empty`: 281 emoji → `InvalidWallPost(TooLong)`; `"  "` → `Empty`; nothing written.
  - `delete_removes_only_that_value`: two posts, delete one; the other remains.
  - `delete_refuses_someone_elses_post`: bob's wire → `NotYourWallPost`, store unchanged.
  - `verify_rejects_key_mismatch`: post signed by a key different from the published identity record → `Ok(None)`.
  - `verify_accepts_and_caches`: two posts by one author → one identity query (count via a wrapping reader).
  - end-to-end test `wall_post_round_trip` in `end_to_end_inmemory.rs`: alice publishes identity and a post, bob's client verifies alice's wire.
- [ ] **Step 2: Run** `cargo test -p dnsmesh-client wall`. Expected: compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace --all-features > /tmp/walls-rs.log 2>&1; echo EXIT=$?`. Expected: `EXIT=0`; quote the summed passed/ignored count.
- [ ] **Step 5: Commit** `git add crates/dnsmesh-client/src/wall.rs crates/dnsmesh-client/src/lib.rs crates/dnsmesh-client/src/error.rs crates/dnsmesh-client/tests/end_to_end_inmemory.rs && git commit -m "Publish, delete and verify wall posts"`, push, open the PR.

---

## Part 3: App (dnsmesh-app)

Worktree from fresh `origin/main` as `../dnsmesh-app-walls-impl`, branch `feat/78-public-walls`. After the library PR merges, set `.dnsmesh-rs-ref` to that merge sha in Task A1.

### Task A1: Node address and wall commands

**Files:**
- Modify: `src-tauri/src/state.rs` (`PublishConfig` :154-165), `src-tauri/src/commands/nodes.rs` (`register_tsig` :661-787), `src-tauri/src/commands/mod.rs`, `src-tauri/src/lib.rs` (handler list :63-116), `src-tauri/src/error.rs`, `.dnsmesh-rs-ref`
- Create: `src-tauri/src/commands/wall.rs`

**Interfaces:**
- Consumes: L2 methods; app `reqwest` client style from `nodes.rs:425,456` (5 s timeout).
- Produces:
  - `PublishConfig.endpoint: Option<String>` (`#[serde(default)]`, set by `register_tsig`).
  - `fn wall_base_url(cfg: &PublishConfig) -> String`: `endpoint` trimmed of trailing `/`, else `format!("https://{}", cfg.zone)`.
  - Tauri commands, all taking `identity: String`:
    - `wall_policy(identity) -> WallPolicyView { posting: String, allowed: Option<bool>, max_chars: u32, daily_limit: u32, remaining: Option<u32> }`
    - `wall_feed(identity) -> Vec<WallPostView { id: String, author: String, origin: String, ts: u64, text: String, mine: bool }>` (fetch `/v1/wall`, keep only posts `verify_wall_post` accepts, `mine` when author equals the identity)
    - `wall_post(identity, text: String) -> WallPostView`
    - `wall_delete(identity, id: String) -> ()` (finds the wire in a fresh feed fetch, calls `delete_wall_post`)
  - Error mapping: an `UpdateRejected` from a wall command becomes `CommandError { kind: "wall_refused", message: "Your node did not accept this post. You may be over today's limit, posting may be off for you on this node, or your computer's clock may be wrong." }`; `InvalidWallPost` becomes kind `"wall_invalid"` with a sentence per problem; an unreachable node becomes kind `"wall_unreachable"`, `"Could not reach your node's wall. Check your connection and try again."`. A missing publish config keeps today's `"publish_unconfigured"`.

- [ ] **Step 1: Write the failing tests** (inline in `wall.rs` and `state.rs`): `old_publish_config_without_endpoint_loads` (JSON without `endpoint` deserialises, `endpoint == None`); `wall_base_url_prefers_endpoint` and `wall_base_url_falls_back_to_zone`; `update_rejected_maps_to_wall_refused` (message contains "clock"); `invalid_text_maps_to_wall_invalid`; `feed_drops_posts_that_fail_verification` (feed JSON parsing helper `parse_feed(json, verifier)` with a stub verifier returning None for one id).
- [ ] **Step 2: Run** on alkapro in `src-tauri`: `cargo test wall`. Expected: compile failure.
- [ ] **Step 3: Implement**, register the four commands in `lib.rs`, bump `.dnsmesh-rs-ref`.
- [ ] **Step 4: Run** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`. Expected: all pass.
- [ ] **Step 5: Commit** `git add .dnsmesh-rs-ref src-tauri/src/state.rs src-tauri/src/commands/nodes.rs src-tauri/src/commands/mod.rs src-tauri/src/commands/wall.rs src-tauri/src/lib.rs src-tauri/src/error.rs && git commit -m "Add wall commands and remember the node address"`

### Task A2: Wall store and API wrappers

**Files:**
- Modify: `src/lib/api.ts` (beside `sendMessage` :206-214)
- Create: `src/lib/stores/wall.ts`, `tests/wall.test.mjs`

**Interfaces:**
- Consumes: A1 commands.
- Produces:
  - `api.wallPolicy(identity)`, `api.wallFeed(identity)`, `api.wallPost(identity, text)`, `api.wallDelete(identity, id)`
  - `wall.ts`: `wallFeed` (writable array), `wallPolicy` (writable or null), `wallError` (writable string or null), `loadWall(): Promise<void>`, `postToWall(text: string): Promise<boolean>`, `deleteFromWall(id: string): Promise<void>`, `charCount(text: string): number` (`[...text].length`), `canPost(policy, text): boolean`. Uses `activeIdentity` and a session counter like `groups.ts:36-37` so a late answer for a previous identity is dropped.

- [ ] **Step 1: Write the failing tests** (`node:test`, Vite SSR load as in `tests/groups.test.mjs`, stub `api.*`): `charCount counts emoji as one` (`charCount("😀".repeat(280)) === 280`); `canPost false when not allowed, empty, or over max`; `postToWall prepends the new post and returns true`; `postToWall sets wallError from the command message and returns false`; `late feed for an old identity is ignored`.
- [ ] **Step 2: Run** `node --test tests/wall.test.mjs`. Expected: module not found.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `node --test tests/*.test.mjs && bun run check`. Expected: all pass, 0 errors.
- [ ] **Step 5: Commit** `git add src/lib/api.ts src/lib/stores/wall.ts tests/wall.test.mjs && git commit -m "Add the wall store"`

### Task A3: Public view, menu entry and picker entry

**Files:**
- Create: `src/routes/public/+page.svelte`
- Modify: `src/routes/+layout.svelte` (overflow menu :440-450), `src/routes/+page.svelte` (picker dialog :1020-1085, beside "👥 New group")

**Interfaces:**
- Consumes: A2 store.

Page content, top to bottom: a composer box with the line "Anyone can read this." always visible above it in the warning colour already used for the "could not save" banner; a counter `N / max_chars`; the Post button disabled when `!canPost`; when `allowed === false`, the composer is replaced by "Your node does not let you post to the public wall. You can still read it."; `wallError` shown under the box; then the feed, newest first, each post showing `author`, relative time, text (Svelte `{text}` interpolation only, `white-space: pre-wrap`), and a Delete button on `mine` posts with a confirm step. Load on mount and on identity change. Menu entry "Public wall" calls `navTo("/public")`; the picker gets a "🌐 Public wall" button that closes the picker and navigates there.

- [ ] **Step 1: Write the failing test** in `tests/wall.test.mjs`: `public page never uses raw html` (read `src/routes/public/+page.svelte` as text and assert it does not contain `{@html`).
- [ ] **Step 2: Run** `node --test tests/wall.test.mjs`. Expected: fails (file missing).
- [ ] **Step 3: Implement** the page and both entries.
- [ ] **Step 4: Run** `node --test tests/*.test.mjs && bun run check`, then on alkapro `cargo test` in `src-tauri`. Expected: all pass. Then build and open the app once against a local node from Part 1 (`DMP_WALL_*` defaults) and post, see the post, delete it; note the result in the PR.
- [ ] **Step 5: Commit** `git add src/routes/public/+page.svelte src/routes/+layout.svelte src/routes/+page.svelte tests/wall.test.mjs && git commit -m "Add the Public wall view"`, push, open the PR.
