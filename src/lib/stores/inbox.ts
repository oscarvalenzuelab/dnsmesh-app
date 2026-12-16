// Inbox store. Pairs the SDK's pull-only `receive_messages` with the
// per-identity `inbox.jsonl` file so messages survive identity switches
// (the SDK replay cache returns each message only once).

import { writable, get } from "svelte/store";
import { api, type InboxRow, type InboxMessageView } from "$lib/api";
import { activeIdentity } from "$lib/stores/identity";

export const inbox = writable<InboxRow[]>([]);
export const inboxError = writable<string | null>(null);

// Set to `true` when consecutive `pollInbox` failures keep happening
// even after an automatic resolver-pool rebuild. The UI surfaces this
// as a "network may be stale" banner pointing at Settings → Refresh
// network. Cleared on the next successful poll.
export const inboxStaleNetwork = writable<boolean>(false);

// Number of consecutive `pollInbox` failures since the last success.
// Drives the auto-refresh trigger below.
let consecutiveFailures = 0;
// Have we already fired an automatic `refresh_network` for the current
// failure run? Prevents firing it on every tick after the threshold.
let autoRefreshFired = false;
// Guards against overlapping refresh calls if a poll fails while the
// previous auto-refresh is still in flight.
let autoRefreshInFlight = false;

const AUTO_REFRESH_FAILURE_THRESHOLD = 2;

// Clearing the store invalidates outstanding work, even on a quick
// lock and unlock of the same username.
let session = 0;
let pendingLoad: Promise<void> | null = null;
let pendingPoll: Promise<number> | null = null;

function isCurrent(start: number, username: string): boolean {
  return session === start && get(activeIdentity)?.username === username;
}

// Replace the in-memory store from disk. Failures surface via
// `inboxError`; we never throw, so other pages keep working.
export function hydrateInbox(): Promise<void> {
  const username = get(activeIdentity)?.username;
  if (!username) return Promise.resolve();
  const start = session;
  inboxError.set(null);
  const load = api.inboxLoad().then(
    (rows) => {
      if (pendingLoad === load && isCurrent(start, username)) inbox.set(rows);
    },
    (err) => {
      if (pendingLoad === load && isCurrent(start, username)) {
        inboxError.set(formatError(err));
      }
    },
  ).finally(() => {
    if (pendingLoad === load) pendingLoad = null;
  });
  pendingLoad = load;
  return load;
}

// The layout timer, focused thread and post-send refresh share one pull.
export function pollInbox(): Promise<number> {
  const username = get(activeIdentity)?.username;
  if (!username) return Promise.resolve(0);
  if (pendingPoll) return pendingPoll;
  const poll = pullMessages(session, username).finally(() => {
    if (pendingPoll === poll) pendingPoll = null;
  });
  pendingPoll = poll;
  return poll;
}

async function pullMessages(start: number, username: string): Promise<number> {
  inboxError.set(null);
  try {
    const fresh = await api.receiveMessages();
    if (!isCurrent(start, username)) return 0;
    if (!fresh.length) {
      onPollSuccess();
      return 0;
    }

    const rows = fresh.map(toPersisted);
    const result = await api.inboxAppend(rows);
    // Let a concurrent disk snapshot land before merging new messages.
    while (isCurrent(start, username) && pendingLoad) await pendingLoad;
    if (!isCurrent(start, username)) return 0;
    const existing = get(inbox);
    const seen = new Set(existing.map((m) => m.msg_id_hex));
    const additions: InboxRow[] = [];
    for (const row of rows) {
      if (seen.has(row.msg_id_hex)) continue;
      seen.add(row.msg_id_hex);
      additions.push({ ...row, read: false });
    }
    if (additions.length) inbox.set([...additions.reverse(), ...existing]);
    onPollSuccess();
    return result.appended;
  } catch (err) {
    if (!isCurrent(start, username)) return 0;
    inboxError.set(formatError(err));
    onPollFailure();
    return 0;
  }
}

// One `pollInbox` succeeded. Clear the failure counter and any "stale
// network" banner — whatever the resolver pool's state was, it works
// now.
function onPollSuccess(): void {
  consecutiveFailures = 0;
  autoRefreshFired = false;
  inboxStaleNetwork.set(false);
}

// One `pollInbox` failed. Increment the counter and, on the second
// consecutive failure, automatically rebuild the resolver pool. If
// failures keep happening after the auto-refresh, surface the banner.
function onPollFailure(): void {
  consecutiveFailures += 1;
  if (consecutiveFailures < AUTO_REFRESH_FAILURE_THRESHOLD) return;
  if (!autoRefreshFired) {
    autoRefreshFired = true;
    void triggerAutoRefresh();
  } else {
    inboxStaleNetwork.set(true);
  }
}

async function triggerAutoRefresh(): Promise<void> {
  if (autoRefreshInFlight) return;
  if (get(activeIdentity) === null) return;
  autoRefreshInFlight = true;
  try {
    await api.refreshNetwork();
  } catch (err) {
    // Refresh-network failures aren't surfaced inline; the banner that
    // fires on the *next* failed poll is the user-visible signal.
    console.warn("auto refresh_network failed", err);
  } finally {
    autoRefreshInFlight = false;
  }
}



// Update the conversation once and persist all changed ids in one write.
export async function markRead(ids: string[]): Promise<void> {
  if (!ids.length) return;
  const read = new Set(ids);
  inbox.update((rows) =>
    rows.map((r) => (read.has(r.msg_id_hex) ? { ...r, read: true } : r)),
  );
  try {
    await api.inboxMarkRead(ids);
  } catch (err) {
    console.warn("inbox_mark_read failed", err);
  }
}

// Backend treats unknown ids as a no-op, so this returns true on success
// even when zero rows actually matched.
export async function deleteMessages(msgIdHexes: string[]): Promise<boolean> {
  if (msgIdHexes.length === 0) return true;
  inboxError.set(null);
  try {
    await api.inboxDelete(msgIdHexes);
    const drop = new Set(msgIdHexes.map((id) => id.toLowerCase()));
    inbox.update((rows) =>
      rows.filter((r) => !drop.has(r.msg_id_hex.toLowerCase())),
    );
    return true;
  } catch (err) {
    inboxError.set(formatError(err));
    return false;
  }
}

// Drop the in-memory inbox without touching disk. Called on lock so a
// stale list doesn't bleed across the boundary.
export function clearInbox(): void {
  session++;
  pendingLoad = null;
  pendingPoll = null;
  inbox.set([]);
  inboxError.set(null);
  consecutiveFailures = 0;
  autoRefreshFired = false;
  inboxStaleNetwork.set(false);
}

function toPersisted(m: InboxMessageView) {
  return {
    sender_signing_pk_hex: m.sender_signing_pk_hex,
    msg_id_hex: m.msg_id_hex,
    timestamp: m.timestamp,
    plaintext_utf8: m.plaintext_utf8,
    plaintext_bytes: m.plaintext_bytes,
    sender_label: m.sender_label,
  };
}

function formatError(err: unknown): string {
  if (err && typeof err === "object" && "message" in err) {
    return String((err as { message: unknown }).message);
  }
  return String(err);
}
