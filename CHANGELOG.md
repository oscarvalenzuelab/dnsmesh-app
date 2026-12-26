# Changelog

All notable changes to this project will be documented in this file.

The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
This project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

This desktop client embeds the
[`dnsmesh-rs`](https://github.com/oscarvalenzuelab/dnsmesh-rs) SDK,
which is wire-compatible with the Python reference at
[oscarvalenzuelab/DNSMeshProtocol](https://github.com/oscarvalenzuelab/DNSMeshProtocol);
breaking wire-format changes there will be reflected here.

## [Unreleased]

## [0.1.0-alpha.28] - 2026-12-25

### Security

- The app now remembers which operator key runs a zone the first time
  you sign up there. If a later sign-up points at a node that key does
  not vouch for, the app stops before contacting it and asks you first.
  Saying yes covers that one node only. (#110)

## [0.1.0-alpha.27] - 2026-12-25

### Added

- A warning two weeks before your publishing key runs out, with a Renew
  key button. Once it has run out the banner turns red. Renewing makes
  this computer the one in use, and any other computer stops publishing.
  (#108)

### Fixed

- When a router or internet provider answered DNS without a signature,
  the app said the account was in use on another computer. It now says to
  try a VPN or another network, and this computer stays the one in use.
  (dnsmesh-rs#68, #108)

## [0.1.0-alpha.26] - 2026-12-24

The alpha.25 build failed on every platform and was never published. This
release has the same changes.

### Added

- New message requests show up by themselves, with a "requests waiting"
  button in the top bar and a notification when the app is in the
  background. (#92)
- Delete an identity from this computer, from the Identities page. It asks
  you to type the name, offers a backup first, and can also remove its
  records from DNS. (#93)

### Changed

- The public wall looks for new posts every minute while it is on screen,
  and when you come back to the window. (#94)

### Fixed

- A prekey used while a refresh was running could be put back in DNS. It
  is now taken back out. (dnsmesh-rs#60)
- The release build failed because two Tauri packages were on different
  versions. (#106)

## [0.1.0-alpha.24] - 2026-12-24

### Changed

- Prekeys now refresh by themselves, on unlock and every hour after, and
  only on the computer in use. They last a week instead of a day. (#91)
- A message is never sent without forward secrecy unless you say so. When
  someone has no fresh prekeys, the app tells you and offers "Send anyway",
  and that message is marked in the chat. (dnsmesh-rs#59)

## [0.1.0-alpha.23] - 2026-12-23

### Added

- One account on two computers, used on one at a time. A copied (imported)
  account starts "not in use here" and writes nothing to the node. Press
  **Use it here** to move the account to this computer: new messages then
  reach it, and the other computer stops. Switching back is the same button.
  Messages already delivered stay where they arrived.
- **Sign out every computer** in Settings. No computer can write for the
  account until "Use it here" is pressed on one.

### Fixed

- The computer that is left out shows the "in use on another computer"
  banner instead of a raw DNS error.
- Prekeys copied in by an import still open old messages, but are never
  published again.

## [0.1.0-alpha.22] - 2026-12-22

### Fixed

- Refresh prekeys works again on an identity that still holds the previous
  batch. The app sent every live prekey, old and new. That is more than the
  64 a node accepts at one name, so the node refused it ("Query Refused") and
  the prekeys ran out. It now advertises the newest 64, and makes at most 64
  per refresh.

## [0.1.0-alpha.21] - 2026-12-22

### Fixed

- Registering an identity now saves the publishing key it mints. Before, the
  key was minted and left unsaved unless you noticed and pressed Save, so the
  app reported REGISTERED and the next send failed with "send requires a
  configured publish (TSIG) destination".

### Changed

- Rebuilt against the current SDK, which brings three fixes:
  - A message that is found but not delivered now says why it was passed
    over, instead of disappearing from the count silently.
  - A publish that is never sent returns the reason it was refused, rather
    than a bare failure.
  - The DNS records an identity owns are replaced rather than appended to. A
    key rotation used to leave the old record beside the new one, so a
    resolver could still hand a sender the keys the rotation existed to
    retire.

## [0.1.0-alpha.20] - 2026-12-21

### Added

- On someone else's wall post, click their name or picture to add them to
  your contacts or message them. Each post also has **Reply on wall** and
  **Reply privately**.

### Changed

- **Intros** are now called **Requests**.

### Fixed

- Wall posts longer than about 25 characters failed with "Your node did not
  accept this post". Long records are now split the way DNS requires.

## [0.1.0-alpha.19] - 2026-12-21

### Fixed

- You can now use the same name on two nodes, such as alkamod on
  dmp.dnsmesh.io and alkamod on dnsmesh.pro. Before, creating the second one
  failed at "Creating identity". Your existing identities are unchanged.
- Restoring a backup or importing from the CLI under a new local name no
  longer changes the name others see.

## [0.1.0-alpha.18] - 2026-12-21

### Changed

- On a wide window, a **Public wall** row at the top of the chat list brings
  the wall back from any open chat.
- On a narrow window a bar at the bottom switches between **Public**,
  **Chats** and **New**. Public shows only when your node has a wall.
- Wall posts show a round picture with the author's first letter, the name
  without the domain, the message, and a small line under it with the time,
  where the post came from, and **Delete** on your own posts.
- Public wall is no longer in the menu or the new-chat picker; the wall row
  and the Public button replace them.

## [0.1.0-alpha.17] - 2026-12-21

### Changed

- The public wall is now the home screen: with no chat open, the space
  beside the chat list shows your node's wall. If the node has no wall, or
  could not be reached, the space stays empty as before. On a narrow
  window the wall still opens from **New chat → Public wall**.
- Deleting your own wall post is a small trash button on the right of the
  post. Click it, then **Delete** to confirm or **✕** to keep the post.

## [0.1.0-alpha.16] - 2026-12-20

SDK pin moves to `dnsmesh-rs` `1d20c2e`.

### Added

- A Public wall screen, from the menu or the new-conversation picker. Post
  short public text to your node's wall, read the posts of the nodes it
  federates with, and delete your own posts. Every post is checked against its
  author's published identity before it is shown. Needs a node on 0.9.0 or
  later; on an older node the screen says the node has no wall yet.
- Registering with a node now saves the node's address, so the app can find
  its wall. Identities registered earlier may need to register again.
- The app warns when an identity is not published or its prekeys are running
  out.

### Fixed

- The inbox says when a check could not look at some messages, instead of
  looking empty.

## [0.1.0-alpha.15] - 2026-12-19

SDK pin moves to `dnsmesh-rs` `1aae8ac`.

### Fixed

- Sending works on networks that block DNS over UDP. When a send gets no
  answer over UDP, the app tries once more over TCP.
- A send that got no answer is no longer reported as refused by the server.
- The warning that received messages could not be saved now stays up until
  you lock the app, instead of going away at the next inbox check.

### Security

- `cookie` updated to 0.18.3 (GHSA-8wcq-xq25-7fhm).

## [0.1.0-alpha.14] - 2026-12-16 - group chats

SDK pin moves to `dnsmesh-rs` `2ae344f`.

### Added

- Group chats with up to 20 people. Use **+ New chat**, then **New group**.
  Each person gets their own encrypted copy. If some copies fail, the message
  says who did not get it and can be sent again to just them. Groups made by
  people who are not your contacts wait under Intros. Everyone in a group needs
  this version or newer.
- Settings has a separate choice for how long group messages wait. The default
  is about one day.
- Settings lets you choose how long a message waits for the other person,
  from one hour (the default) to about one day. It used to be five minutes, so a
  message was lost if the other person's app was closed for longer (#56).

### Fixed

- Contacts with the same username on different nodes no longer overwrite each
  other or share one chat. Messages go to the full address (#56).
- Text you typed but did not send no longer follows you into the next chat or
  identity you open, where it could go to the wrong person (#56).
- Deleting a contact now asks with a second click, and says so when there was
  nothing to delete (#56).

## [0.1.0-alpha.13] - 2026-12-16 - checks take seconds

SDK pin moves to `dnsmesh-rs` `a7ea0db`, which also updates the DNS library
to hickory 0.26.2.

### Fixed

- Checking for messages is much faster. Mailbox slots are looked up 10 at a
  time instead of one by one, and one dead DNS resolver no longer stretches a
  check to minutes.
- Locking, unlocking and switching identity no longer wait for a message
  check or a send to finish.
- Checks no longer pile up when one takes longer than the polling interval.
- Messages picked up by a check are no longer lost when you lock the app,
  switch identity or change publish settings before it finishes.

## [0.1.0-alpha.12] - 2026-07-31 - failures explain themselves

SDK pin moves to `sdk-v0.4.0`.

### Fixed

- A failed publish says why. It used to report only the name, so a wrong
  TSIG secret, a name outside the key's scope, clock skew and an
  unreachable server all looked the same and none could be diagnosed from
  the app. If publishing has been failing for you, this build will name the
  cause.
- The cross-zone send warning no longer fires on every message. Every
  identity is seeded with the other federation zones, publishing into one
  needs credentials for that zone's node, and most people are registered
  with a single node, so the warning was constant and therefore ignorable.
  It now interrupts only when your own zone claim fails, which is the case
  that can leave a message undiscoverable.

### Added

- End-to-end coverage of the desktop create-and-register flow, driving the
  real commands in the order the Identities page calls them and confirming
  the record resolves. There was none before, which is why registration
  reports could not be confirmed or ruled out.

## [0.1.0-alpha.11] - 2026-07-31 - cross-zone sends stop lying

SDK pin moves to `sdk-v0.3.0`.

### Fixed

- A message that cannot be announced in a provider zone no longer reports
  plain success. Sending across zones failed this way every time: your
  publish credentials cover your own zone, not the recipient's, so the
  claim record that lets an un-pinned recipient discover the message was
  silently dropped while the send looked fine. The composer now says the
  message went out but could not be announced there, and that someone who
  has not already added you will not see it.

### Note

Found by running the whole send path against the live public nodes, which
had not been done on the encrypted build. Publish, prekeys, send and
receive all work; this was the one thing quietly broken.

## [0.1.0-alpha.10] - 2026-07-30 - Android build fix

Ships the Android APK that alpha.9 was missing. No app-side change from
alpha.9 otherwise.

SDK pin moves to `sdk-v0.2.1`.

### Fixed

- The Android APK builds again. Vendored OpenSSL 3.6 emits SM4 AVX
  instructions the NDK r26 assembler does not understand, which killed the
  x86_64 Android leg of the alpha.9 release. Fixed in the SDK by holding
  `openssl-src` at the 3.5 series.

### Note

alpha.9 is a desktop-only release: its Linux, macOS and Windows artifacts
are fine, but it has no APK. Android users want this one.

## [0.1.0-alpha.9] - 2026-07-30 - encryption at rest

Everything on disk that carries message content or key material is now
encrypted with a key derived from the identity passphrase. Until this
release the passphrase only derived keys; it did not protect anything
sitting in the identity folder.

SDK pin moves to `sdk-v0.2.0`.

### Breaking

- Identities created by earlier versions cannot be opened. Their database
  predates encryption and there is no in-place upgrade, so the identity
  has to be recreated. Both unlock screens explain this instead of
  reporting a generic failure.
- The backup archive is encrypted under a passphrase you set at export
  time, separate from the identity passphrase. It cannot be recovered:
  without it the backup will not restore. Archives from earlier versions
  are plaintext and restoring one says so rather than blaming the
  passphrase.

### Added

- The sqlite database is encrypted with SQLCipher.
- The received history, the sent log and the read-state file are
  encrypted, one record per line so a damaged line costs one message
  rather than the whole history.
- The sent log moved out of localStorage into the identity folder. It
  had been sitting outside it in the clear, which meant wiping the
  database still left one side of every conversation readable.
- The TSIG secret goes into the OS credential store on macOS, Windows and
  Linux. On Android it is encrypted in the identity folder instead,
  because the credential-store library has no Android backend and would
  silently persist nothing.
- Unlock rejects a wrong passphrase instead of deriving a different
  identity under the same name. Identities created before verification
  shipped ask for confirmation once, and the verifier is only recorded
  after the database confirms the passphrase is right.
- End-to-end tests against the live public nodes, run with
  `cargo test --test public_network_e2e -- --ignored`.

### Fixed

- Deleting a message no longer rewrites the remaining ones in plaintext.
- Plaintext history from an older build is migrated rather than skipped,
  so upgrading does not silently empty the inbox or leave readable copies
  behind.
- Sent-log writes name the identity they are for, so switching identity
  mid-write cannot file a message under the wrong one.
- Exporting a backup requires the identity to be unlocked. It previously
  accepted any username from the index with no passphrase at all.

### Notes

Wire format is unchanged, so this does not affect interoperability with
peers running older versions.

Filenames, folder names and file sizes are not hidden. Which identities
exist and roughly how much traffic they have seen is still observable.
See SECURITY.md.

## [0.1.0-alpha.8] — 2026-05-15 — First-contact UX completion

Closes the cross-zone first-contact UX gap end-to-end. Surfaced
during a live end-to-end test against the three production
federation zones: a stranger on `dmp.dnsmesh.io` sending to a
freshly-installed identity on `dmp.dnsmesh.de` previously failed
silently. With this release, the message arrives, lights up a
badge on the receiver's inbox, and a one-click "Pin and reply"
turns the conversation into a normal pinned contact.

SDK pin unchanged (`sdk-v0.1.2`) — these are desktop-side fixes
on top of the existing SDK surface.

### Added

- **Intro badge + inbox banner.** Brand-new `intros` store mirrors
  the SDK's pending-quarantine list, derived `introCount`. The
  overflow menu's **Intros** entry shows a numeric badge; the
  hamburger button shows a small dot when count > 0. The sidebar
  on `/` renders a click-through banner ("N messages from new
  senders — review →") that links straight to `/intro`. Per-poll
  `refreshIntros()` alongside `pollInbox()` keeps the count
  current. (#22)
- **Default `claim_via` on fresh identities.** New identities
  created in this version get `claim_via` seeded with the public
  federation zones (`dmp.dnsmesh.io`, `dmp.dnsmesh.de`,
  `dmp.dnsmesh.pro`, minus the own zone). Without this, cross-zone
  first-contact couldn't work out of the box — the receive-side
  `receive_via_claim` walk never fired. Existing identities are
  not modified; users edit their list in Settings → Claim-via
  zones. (#22)
- **One-click "Pin and reply".** When replying to an accepted
  (but not trusted) intro fails with `contact_not_found`, the
  chat view now offers a "Pin <addr> and reply" button alongside
  the error. It calls `fetch_and_add_contact` to resolve the SPK
  via DNS, refreshes contacts, updates `activeKey` to the
  post-pin bucket, and retries the send. v1 (no envelope) or
  envelope-not-verified senders keep getting the prior error
  pointing at + New chat. (#22)

### Changed

- **Send always includes the sender's own zone in claim-via.**
  Manifest + chunks already land in our own zone, but without an
  own-zone claim record a receiver walking us via the new
  `claim_via` default has nothing concrete to discover. The send
  command now always routes through `send_message_with_claim`
  with `self.domain` in the provider list (deduped against any
  user-configured zones). Same-zone sends pay a redundant own-zone
  claim that the receiver's replay cache dedupes. (#22)
- **Inbox polling driven by an `$effect` on `$activeIdentity`.**
  Folds inbox polling, per-identity store hydration, the initial
  fresh poll, and cleanup into the same effect that already
  drove the 24h re-publish heartbeat. The previous imperative
  setup in `onMount` + `submitSwitch` + `onDestroy` never ran on
  the Identities-page unlock path, leaving newly-unlocked
  identities with no auto-refreshing inbox until the user
  re-locked and unlocked from the topbar. (#19, #20)

### Fixed

- Accept/trust/block on `/intro` now guard against mid-flight
  identity switches; a late SDK response from one identity can no
  longer mutate the now-active identity's badge or intro list.

## [0.1.0-alpha.7] — 2026-05-15 — Intro queue UI + claim-via + sender labels

Lands the desktop side of the cross-zone first-contact campaign. SDK
pinned at `sdk-v0.1.2` for the DMPv2 envelope wire bits.

### Added

- **Intro queue UI** at `/intro`. Lists pending first-contact
  messages with the SPK-verified `sender_label` (or a truncated SPK
  hex when the envelope was absent), plaintext preview, and three
  actions: Accept (deliver, no pin), Trust (deliver + pin contact),
  Block (drop + denylist). Trust modal pre-fills the address from
  the verified envelope and the SDK re-resolves the IdentityRecord
  before any contact pin lands. (#3, #18)
- **Claim-via configuration** in Settings — repeatable list of
  provider zones for cross-zone first-contact. Non-empty config
  routes sends through `send_message_with_claim` and adds a
  `receive_via_claim` walk per zone to every poll. (#3, #18)
- **Verified sender labels** in the inbox. Unpinned senders with a
  SPK-verified envelope now group into per-label conversations
  instead of the generic "Unknown senders" pile; pinned contacts
  unchanged. (#2, #18)
- Identity publish always advertises DMPv2 capability (`versions =
  [1, 2]`) so v2-aware peers can reach this client with a verified
  envelope. (#18)
- **Auto-refresh identity on unlock + 24h heartbeat.** Alpha testers who
  open the app sporadically were falling out of DNS between sessions —
  new contacts trying to fetch their address got NXDOMAIN until the
  user clicked Re-publish. The desktop now fires `publish_identity`
  once after unlock/switch and again every 24h while the app stays
  open. Skips silently for identities without a TSIG block; logs
  transient publish failures to the console without surfacing a modal.
  (#4, #17)

### Changed

- `InboxMessageView` and `PersistedInboxMessage` carry the new
  `sender_label` field. Existing `inbox.jsonl` rows deserialise as
  `None` via `#[serde(default)]` and progressively gain labels as
  new messages land. (#2, #18)

## 0.1.0-alpha.6 — 2026-05-06

Network resilience release. Fixes the Android-after-VPN-disconnect lockup
and adds a manual recovery button.

### Fixed

- **Resolver pool no longer wedges after a network change.** Hickory's
  UDP sockets stay bound to whichever interface was active at
  construction time; on Android, dropping a VPN left them pointing at
  a dead tunnel and queries silently failed until the user locked +
  unlocked the identity. The unlocked client now sits behind a
  `RefreshableReader` whose inner pool can be swapped at runtime
  without rebuilding the SDK client. (#15)

### Added

- **Settings → Refresh network** button. Rebuilds the resolver pool's
  UDP sockets to recover from VPN drops or other network changes.
- Inbox poll auto-fires the refresh after two consecutive failures. If
  failures keep happening past the auto-refresh, a banner on the chat
  list points at Settings.

## 0.1.0-alpha.5 — 2026-05-06

First release under the new `dnsmesh-app` name.

### Changed

- Project renamed from `dnsmesh-desktop` to `dnsmesh-app`. Cargo
  crate, Rust lib, Tauri identifier (`io.dnsmesh.desktop` →
  `io.dnsmesh.app`), `package.json` name, release tag prefix
  (`desktop-v*` → `v*`), and all repo URLs in README, SECURITY,
  CONTRIBUTING, and the in-app About page point at the new
  GitHub URL. Old `dnsmesh-desktop` URLs auto-redirect on GitHub.
- Releases no longer auto-mark alpha/beta/rc tags as pre-release.

## 0.1.0-alpha.4 — 2026-05-06

Android UX polish.

### Changed

- Android header now sits below the system status bar instead of
  being painted over by the clock and notification icons. CSS uses
  `env(safe-area-inset-*)`; desktop is unchanged.
- Header tap targets bumped to 40px so the menu button is reachable
  on phones.
- Global-nav glyph swapped from `⋯` to `☰`. Hamburger is the
  recognized affordance for primary navigation; the per-thread
  `⋯` (Clear chat) stays as kebab since it is contextual.
- The committed Android icons in `src-tauri/icons/android/` now
  ship with the APK. Tauri's mobile init was generating a
  placeholder icon set that the release was using instead.
- Em-dash sweep across the chat shell, About, Contacts, Settings,
  and Identities pages.

## 0.1.0-alpha.3 — 2026-05-05

Android-becomes-functional release. The `.apk` shipped in alpha.2
installed but crashed on launch and required out-of-band re-signing
to install at all; with the fixes in this tag, sideloading and
running on Android 14 actually works end-to-end.

### Changed

- **Android identities root** now resolves via Tauri's
  `app_local_data_dir()` instead of `$HOME` (which Android sandboxes
  don't expose). Desktop behavior unchanged. (#7)
- **Android APK is now debug-signed by CI.** Generates the public
  Android debug keystore on the fly, signs with `apksigner`, and
  uploads only the signed asset. Sideload via `adb install` now works
  out of the box. (#9)

### Fixed

- **Clear chat button.** The Tauri webview was silently returning
  `false` from `window.confirm()`, so the click chain never reached
  the actual clear path. Replaced with a two-click inline confirm
  (`Clear chat` → `Yes, clear / Cancel`) that resets cleanly across
  conversation switches and identity switches. (#6)
- **Android crash at first launch.** Workaround for a wry < 0.55.x
  ProGuard regression: R8 was stripping `WryActivity.getId()` (the
  Kotlin auto-generated getter no Java/Kotlin code calls but tao's
  JNI bridge does at `onActivityCreate`), causing `tao` to panic
  with `JavaException: NoSuchMethodError`. The release-android
  workflow now patches the keep rule, busts R8's incremental cache,
  re-runs gradle, and verifies via `dexdump` that `getId()` actually
  landed inside the WryActivity class block. The workaround
  self-removes once wry > 0.55.x flows in transitively (upstream
  fix: tauri-apps/wry#1721). (#8)

## 0.1.0-alpha.2 — 2026-05-04

Pivot release: messenger-style chat UI, Android APK in the build
matrix, and a round of audit fixes.

### Added

- **Messenger-style chat shell.** Replaces the inbox + compose
  mailbox at `/`. Conversation list keyed per pinned contact (plus
  one "Unknown senders" bucket for un-pinned), thread view with
  bubbles, bottom composer, per-thread `⋯` menu with **Clear chat**.
- **Per-identity sent-message store** (localStorage proto;
  `lib/stores/sent.ts`). Auto-deletes after a user-configurable TTL
  (1 / 6 / 12 / 24 hours, default 24h) — surfaced under
  Settings → "Sent-message retention". To be promoted to a
  Rust-side `sent.jsonl` once the wire shape is confirmed.
- **MSN/Trillian-style emoticon shortcodes.** `:)`, `<3`, `(y)`,
  etc. render as unicode glyphs in chat bubbles via
  `lib/emoticons.ts`. Composer also has a 35-glyph emoji picker.
- **Hidden polling.** 60s background tick + 10s "fast" tick while a
  thread is open. Replaces the manual Refresh.
- **+ New chat picker.** Search existing contacts or fetch a new
  contact by `user@domain` inline; opens the conversation directly.
- **Header overflow `⋯` menu** (Chat / Contacts / Identities /
  Settings / About) replaces the always-visible left sidebar.
  Brand mark links home from anywhere.
- **Android APK build.** New `release-android.yml` workflow added
  to the orchestrator; the next `v*` tag fans out to four
  platforms instead of three. APK is signed with Android's debug
  keystore — sideloadable, won't pass the Play Store. Real signing
  comes when there's a keystore secret to wire in. **Experimental:**
  the build proves the APK compiles; runtime DNS UPDATE behavior
  inside Android's network sandbox is still being validated.

### Changed

- Default window size shrunk from 1024×720 to **680×720** (2/3
  width). `minWidth` dropped from 800 to 360 so the shell collapses
  cleanly on narrow desktops.
- Chat shell breakpoint set to 560px (two-column → single-column),
  with the conversation rail trimmed from 320px to 240px so the
  default window keeps both panes visible.
- Legacy `/compose?to=&reply_to=` URLs now redirect into the chat
  shell with both query params preserved.
- "Compose" button on the Contacts page renamed to "Open chat" and
  routes to `/?contact=<username>`.
- Bumped Rust edition 2021 → 2024 (`src-tauri/Cargo.toml`).

### Fixed

- Send-during-switch race: `send()` now snapshots the active
  identity before awaiting the SDK and drops the row if the
  identity changed mid-flight, instead of writing to the wrong
  per-identity store.
- Identities page switch / lock / create paths now also
  `clearSent` + `hydrateSent` (mirrors the header), so sent rows
  no longer bleed across identities when the switch goes through
  `/identities`.
- `pollInbox` and `hydrateInbox` capture identity at start and
  bail on resolve if it changed, preventing a stale RPC from
  clobbering a freshly-loaded inbox after a lock or switch.
- Mark-read is now a `$effect` keyed on the active conversation's
  message list, so messages arriving via the 10s fast poll mark
  read live without requiring a click.
- New chat picker focuses the search input on open, restores focus
  to the opener on close, and binds Escape to the dialog itself
  (the prior backdrop-bound listener never fired).

### Removed

- Orphan exports from `lib/stores/inbox.ts` (`inboxBusy`,
  `markAllRead`, `deleteMessage`, `inboxSnapshot`) and the orphan
  `receiveMessagesDiagnostic` API + its types from `lib/api.ts`.
  The diagnostic surface can come back if/when needed.

## 0.1.0-alpha.1 — 2026-05-03

First public alpha. Expect rapid churn.

### Added

- Multi-identity support with per-identity Argon2id salt and isolated
  on-disk state (`~/.dmp/identities/<username>/{config.yaml,
  dmp-rs.sqlite, tsig.key, inbox.jsonl, inbox-read.json}`)
- Identity creation, unlock, switch, and lock from the header dropdown
- Inbox with read/unread tracking, single + bulk delete, persistent
  JSONL log, and a Diagnose action for receive-side debugging
- Compose with reply context (sender + timestamp + quoted plaintext)
- Contacts with deterministic-colour avatars, fetch-by-address, manual
  add, and delete
- Settings page: TSIG publish configuration, register / re-register
  against the active node, effective-resolvers display, prekey refresh,
  and backup / restore controls
- Curated DMP node list with live heartbeat checks, merged with the
  upstream directory feed at `dnsmeshprotocol.org/directory/feed.json`
- TSIG-authenticated DNS UPDATE publish (RFC 2136 + RFC 8945) and
  re-publish for key rotation, TTL refresh, and node moves
- Identity backup / restore as a single `.dmp-backup.tar.gz`
- Import existing identity from the dnsmesh CLI's flat `~/.dmp/` layout
- System dark-mode support
- First-run onboarding wizard
- About page

### Known limitations

- macOS and Windows binaries are unsigned. Use the right-click-Open workaround on macOS and "Run anyway" on Windows SmartScreen.
- No auto-update yet — re-download from GH Releases for new versions.
- Passphrase changes are not yet supported (tracked in #1).
- No mobile builds yet.
