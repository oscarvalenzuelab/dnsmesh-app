// The public wall of the node the active identity publishes to.

import { tick } from "svelte";
import { get, writable } from "svelte/store";
import { api, errorText, type WallPolicyView, type WallPostView } from "$lib/api";
import { activeIdentity } from "$lib/stores/identity";

export const wallFeed = writable<WallPostView[]>([]);
export const wallPolicy = writable<WallPolicyView | null>(null);
export const wallError = writable<string | null>(null);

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
    wallFeed.set(feed);
    wallError.set(null);
  } catch (err) {
    if (session !== start || loads !== load) return;
    // A policy from before the failure must not keep posting switched on.
    wallPolicy.set(null);
    wallError.set(errorText(err));
  }
}

/// Returns whether the post went out; `wallError` says why not.
export async function postToWall(text: string): Promise<boolean> {
  const start = session;
  try {
    const made = await api.wallPost(currentIdentity(), text);
    if (session !== start) return false;
    wallFeed.update((feed) => [made, ...feed]);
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
    wallFeed.update((feed) => feed.filter((p) => p.id !== id));
    wallError.set(null);
  } catch (err) {
    if (session === start) wallError.set(errorText(err));
  }
}

export function clearWall(): void {
  session += 1;
  wallFeed.set([]);
  wallPolicy.set(null);
  wallError.set(null);
}
