// The public wall of the node the active identity publishes to.

import { tick } from "svelte";
import { derived, get, writable } from "svelte/store";
import {
  api,
  errorText,
  type ContactView,
  type WallPolicyView,
  type WallPostView,
} from "$lib/api";
import { activeIdentity } from "$lib/stores/identity";
import { contacts, refreshContacts } from "$lib/stores/contacts";

export const wallFeed = writable<WallPostView[]>([]);
export const wallPolicy = writable<WallPolicyView | null>(null);
export const wallError = writable<string | null>(null);
/// True once a load of an available wall has succeeded, until the next
/// failure or clear. Until then an empty feed says nothing about the wall.
export const wallLoaded = writable<boolean>(false);
/// Rows the last load left out because they could not be checked.
export const wallUnchecked = writable<number>(0);
/// Show "nothing on the wall" only for a wall that loaded, is empty, and
/// left nothing out: posts that could not be checked may still be there.
export const wallEmpty = derived(
  [wallLoaded, wallPolicy, wallFeed, wallUnchecked],
  ([loaded, policy, feed, unchecked]) =>
    loaded && policy?.available === true && feed.length === 0 && unchecked === 0,
);
/// The home screen shows the wall in place of its empty pane only once the
/// node has said it has one; any other state keeps the pane empty.
export const wallShowsOnHome = derived(wallPolicy, (policy) => policy?.available === true);
/// The unsent post and the post awaiting a second Delete click. Both belong
/// to the identity that was active when they were made, so a clear drops them.
export const wallDraft = writable<string>("");
export const wallConfirming = writable<string>("");

/// What a node without walls looks like, whichever request found out.
const UNAVAILABLE: WallPolicyView = {
  available: false,
  posting: "nobody",
  allowed: false,
  max_chars: 0,
  daily_limit: 0,
  remaining: 0,
};

function errorKind(err: unknown): string | undefined {
  return typeof err === "object" && err !== null && "kind" in err
    ? String((err as { kind: unknown }).kind)
    : undefined;
}

// Goes up when the wall is cleared and with every load, so an answer that
// comes back late does not replace a newer one, or another identity's.
let session = 0;
let loads = 0;

function currentIdentity(): string {
  const username = get(activeIdentity)?.username;
  if (!username) throw new Error("No identity unlocked.");
  return username;
}

/// Characters as people count them: an emoji is one.
export function charCount(text: string): number {
  return [...text].length;
}

export function canPost(policy: WallPolicyView | null, text: string): boolean {
  if (!policy || !policy.available || policy.allowed !== true) return false;
  if (policy.remaining === 0) return false;
  // Whitespace alone is empty, but the limit counts the text as typed: that
  // is the string the node measures.
  if (text.trim() === "") return false;
  return charCount(text) <= policy.max_chars;
}

export async function loadWall(): Promise<void> {
  // Snapshot after the flush: a clearWall() from a teardown running in the
  // same flush as the call that started this load must not cancel it.
  await tick();
  const start = session;
  const load = ++loads;
  try {
    const identity = currentIdentity();
    const [policy, feed] = await Promise.all([
      api.wallPolicy(identity),
      api.wallFeed(identity),
    ]);
    if (session !== start || loads !== load) return;
    wallPolicy.set(policy);
    wallFeed.set(policy.available ? feed.posts : []);
    wallUnchecked.set(policy.available ? feed.unchecked : 0);
    wallError.set(null);
    wallLoaded.set(policy.available);
  } catch (err) {
    if (session !== start || loads !== load) return;
    wallLoaded.set(false);
    if (errorKind(err) === "wall_unavailable") {
      wallPolicy.set(UNAVAILABLE);
      wallFeed.set([]);
      wallUnchecked.set(0);
      wallError.set(null);
      return;
    }
    // A policy from before the failure must not keep posting switched on.
    wallPolicy.set(null);
    wallError.set(errorText(err));
  }
}

/// Set `store` to `value` only when it differs, so a check that found
/// nothing new leaves the screen alone.
function setIfChanged<T>(store: { set: (v: T) => void }, now: T, value: T): void {
  if (JSON.stringify(now) !== JSON.stringify(value)) store.set(value);
}

let refreshing: Promise<void> | null = null;
let refreshStarted = 0;
/// A refresh with no answer after this long is given up on.
const REFRESH_GIVES_UP_MS = 120_000;

/// Look again at the wall without disturbing what is on screen: nothing
/// changes when nothing is new, and a failure leaves the wall as it is to be
/// tried again next time. A wall whose first load failed is loaded again.
/// While a refresh is on its way, another call shares it rather than
/// overtaking it, so a node slower than the timer still gets its answers
/// shown; one that has not answered in two minutes is given up on.
export function refreshWall(now: number = Date.now()): Promise<void> {
  if (get(wallPolicy) === null) {
    // Still loading, or the load failed and says so.
    return get(wallError) === null ? Promise.resolve() : loadWall();
  }
  if (!refreshing || now - refreshStarted > REFRESH_GIVES_UP_MS) {
    refreshStarted = now;
    const run = lookAgain().finally(() => {
      if (refreshing === run) refreshing = null;
    });
    refreshing = run;
  }
  return refreshing;
}

async function lookAgain(): Promise<void> {
  const start = session;
  const load = ++loads;
  try {
    const identity = currentIdentity();
    const [policy, feed] = await Promise.all([
      api.wallPolicy(identity),
      api.wallFeed(identity),
    ]);
    if (session !== start || loads !== load) return;
    setIfChanged(wallPolicy, get(wallPolicy), policy);
    setIfChanged(wallFeed, get(wallFeed), policy.available ? feed.posts : []);
    setIfChanged(wallUnchecked, get(wallUnchecked), policy.available ? feed.unchecked : 0);
    wallLoaded.set(policy.available);
  } catch (err) {
    console.warn("wall refresh failed", err);
  }
}

/// Returns whether the post went out; `wallError` says why not. The draft is
/// cleared only if it is still the text that was sent, for the same identity.
export async function postToWall(text: string): Promise<boolean> {
  const start = session;
  try {
    const made = await api.wallPost(currentIdentity(), text);
    if (session !== start) return false;
    // A load already in flight answers from before this post.
    loads += 1;
    // A load that finished while the post was on its way may already have
    // it, and its policy already counted it.
    let inserted = false;
    wallFeed.update((feed) => {
      if (feed.some((p) => p.author === made.author && p.id === made.id)) return feed;
      inserted = true;
      return [made, ...feed];
    });
    if (inserted) {
      wallPolicy.update((p) =>
        p && p.remaining !== null ? { ...p, remaining: Math.max(0, p.remaining - 1) } : p,
      );
    }
    if (get(wallDraft) === text) wallDraft.set("");
    wallError.set(null);
    return true;
  } catch (err) {
    if (session === start) wallError.set(errorText(err));
    return false;
  }
}

export async function deleteFromWall(id: string): Promise<void> {
  const start = session;
  try {
    await api.wallDelete(currentIdentity(), id);
    if (session !== start) return;
    // A load already in flight answers from before this delete.
    loads += 1;
    // Another author's post may carry the same id; only ours went.
    wallFeed.update((feed) => feed.filter((p) => !(p.mine && p.id === id)));
    wallError.set(null);
  } catch (err) {
    if (session === start) wallError.set(errorText(err));
  }
}

/// Whether the author of a post (`user@zone`) is already a contact.
export function isContact(list: ContactView[], author: string): boolean {
  const want = author.toLowerCase();
  return list.some((c) => `${c.username}@${c.domain}`.toLowerCase() === want);
}

/// The draft with the author mentioned at the front, for a public reply. A
/// draft that already mentions them anywhere is left as it is.
export function withMention(draft: string, author: string): string {
  const address = author.toLowerCase();
  const mentioned = draft
    .toLowerCase()
    .split(/\s+/)
    .some((word) => word.replace(/[.,!?;:)\]}'"]+$/, "") === `@${address}`);
  return mentioned ? draft : `@${address} ${draft.trimStart()}`;
}

/// Whether the wall still belongs to the identity a step started under.
export function wallSession(): number {
  return session;
}

/// The address to open a chat with the author of a post, adding them to
/// contacts from DNS first when they are not one yet. Null when the identity
/// changed on the way, so nothing should open; a failure throws.
export async function contactFor(author: string): Promise<string | null> {
  const start = session;
  const address = author.toLowerCase();
  if (isContact(get(contacts), address)) return address;
  await api.fetchAndAddContact(address);
  if (session !== start) return null;
  await refreshContacts();
  if (session !== start) return null;
  if (!isContact(get(contacts), address)) {
    throw new Error(`${address} was not added to your contacts.`);
  }
  return address;
}

export function clearWall(): void {
  session += 1;
  // A refresh on its way belongs to the identity before; the next one must
  // not wait for it.
  refreshing = null;
  wallFeed.set([]);
  wallPolicy.set(null);
  wallError.set(null);
  wallLoaded.set(false);
  wallUnchecked.set(0);
  wallDraft.set("");
  wallConfirming.set("");
}
