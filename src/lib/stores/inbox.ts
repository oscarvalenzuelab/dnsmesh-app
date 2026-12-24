// Inbox store. Pairs the SDK's pull-only `receive_messages` with the
// per-identity `inbox.jsonl` file so messages survive identity switches
// (the SDK replay cache returns each message only once).

import { writable, get } from "svelte/store";
import { api, type InboxRow } from "$lib/api";
import { activeIdentity } from "$lib/stores/identity";
import { refreshGroups } from "$lib/stores/groups";
import { refreshIntros } from "$lib/stores/intros";

export const inbox = writable<InboxRow[]>([]);
export const inboxError = writable<string | null>(null);
// Received messages that could not be written to disk live only in memory
// until the next lock. Kept apart from `inboxError`, which every check
// resets, so the warning stays up as long as that is true.
export const inboxSaveError = writable<string | null>(null);
// Set when the last check could not look at some messages. They were left
// unread and the next check tries them again, so the next check that
// returns replaces this.
export const inboxCheckWarning = writable<string | null>(null);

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
// Ids deleted since unlock. A check or disk load that started before the
// delete can still return them.
const deleted = new Set<string>();

function withoutDeleted<T extends { msg_id_hex: string }>(rows: T[]): T[] {
  return rows.filter((r) => !deleted.has(r.msg_id_hex.toLowerCase()));
}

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
      if (pendingLoad === load && isCurrent(start, username)) {
        inbox.set(withoutDeleted(rows));
      }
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
    const { messages: fresh, save_error, check_error } = await api.receiveMessages();
    // A check can bring new groups and member lists. The mail does not wait
    // for that.
    if (isCurrent(start, username)) {
      void refreshGroups().catch((err) =>
        console.warn("group refresh failed", err),
      );
      // A first message from someone new waits under Requests. Every check
      // looks, so it shows up without a trip to that page.
      void refreshIntros().catch((err) =>
        console.warn("request refresh failed", err),
      );
    }
    // The backend has already saved these to the inbox of the identity the
    // check started with. After a lock or switch, the list on screen may
    // have loaded before that save, so load it again.
    if (!isCurrent(start, username)) {
      if (fresh.length) await hydrateInbox();
      if (save_error) inboxSaveError.set(save_error);
      return 0;
    }
    inboxCheckWarning.set(check_error);
    if (!fresh.length) {
      onPollSuccess();
      return 0;
    }

    // Let a concurrent disk snapshot land before merging new messages.
    while (isCurrent(start, username) && pendingLoad) await pendingLoad;
    if (!isCurrent(start, username)) return 0;
    const existing = get(inbox);
    const seen = new Set(existing.map((m) => m.msg_id_hex));
    const additions: InboxRow[] = [];
    for (const row of withoutDeleted(fresh)) {
      if (seen.has(row.msg_id_hex)) continue;
      seen.add(row.msg_id_hex);
      additions.push({ ...row, read: false });
    }
    if (additions.length) inbox.set([...additions.reverse(), ...existing]);
    onPollSuccess();
    if (save_error) inboxSaveError.set(save_error);
    return new Set(fresh.map((m) => m.msg_id_hex)).size;
  } catch (err) {
    if (!isCurrent(start, username)) return 0;
    inboxError.set(formatError(err));
    onPollFailure();
    return 0;
  }
}

// Refresh on the Requests page: check for new mail, then read the list.
// Reading alone shows only what an earlier check already brought in.
export async function checkForRequests(): Promise<void> {
  await pollInbox();
  await refreshIntros();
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
    for (const id of msgIdHexes) deleted.add(id.toLowerCase());
    inbox.update(withoutDeleted);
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
  deleted.clear();
  inbox.set([]);
  inboxError.set(null);
  inboxSaveError.set(null);
  inboxCheckWarning.set(null);
  consecutiveFailures = 0;
  autoRefreshFired = false;
  inboxStaleNetwork.set(false);
}

function formatError(err: unknown): string {
  if (err && typeof err === "object" && "message" in err) {
    return String((err as { message: unknown }).message);
  }
  return String(err);
}
