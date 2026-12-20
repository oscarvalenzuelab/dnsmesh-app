// Active identity store. `null` means no identity unlocked.

import { get, writable } from "svelte/store";
import {
  api,
  errorText,
  isTsigRejected,
  type IdentityHealth,
  type IdentityInfo,
  type MaybeRepublishResult,
  type PublishedStatus,
} from "$lib/api";

export const activeIdentity = writable<IdentityInfo | null>(null);

// Cached DNS-publish status; `null` is treated as "unknown, show Publish".
// Derived from `identityHealth` so the row and the warnings never disagree.
export const publishedStatus = writable<PublishedStatus | null>(null);

// What DNS says about the active identity's record and prekeys; `null`
// until the first check finishes.
export const identityHealth = writable<IdentityHealth | null>(null);

// Reason the last background republish failed; cleared when one succeeds.
export const republishError = writable<string | null>(null);

// The node refused the active identity's publishing (TSIG) key on the last
// publish attempt, foreground or background. Cleared by the next publish
// that gets through, and by renewing the key.
export const keyRejected = writable<boolean>(false);

export function clearIdentityHealth(): void {
  publishedStatus.set(null);
  identityHealth.set(null);
  republishError.set(null);
  keyRejected.set(false);
}

/** Record how a foreground publish ended: `null` for success, else the
 * error it threw. Only a key refusal or a success changes anything. */
export function notePublishOutcome(err: unknown): void {
  if (err === null) keyRejected.set(false);
  else if (isTsigRejected(err)) keyRejected.set(true);
}

export async function refreshActiveIdentity(): Promise<void> {
  try {
    const info = await api.getIdentityInfo();
    // Another identity's health and republish error do not describe this one.
    if (info?.username !== get(activeIdentity)?.username) clearIdentityHealth();
    activeIdentity.set(info);
    if (info) {
      // Fire-and-forget so the network check doesn't block unlock UX.
      void refreshPublishedStatus();
    } else {
      clearIdentityHealth();
    }
  } catch {
    activeIdentity.set(null);
    clearIdentityHealth();
  }
}

export async function refreshPublishedStatus(): Promise<void> {
  const who = get(activeIdentity)?.username;
  let health: IdentityHealth;
  try {
    health = await api.identityHealth();
  } catch (err) {
    // A failed check is "could not check", never "fine" and never "broken".
    const reason = errorText(err);
    health = {
      record: { status: "unknown", reason },
      prekeys: { status: "unknown", reason },
      record_ttl_seconds: 0,
    };
  }
  // A check that outlived a lock or a switch describes someone else.
  if (get(activeIdentity)?.username !== who) return;
  identityHealth.set(health);
  const record = health.record;
  publishedStatus.set(
    record.status === "unknown"
      ? { status: "unknown", reason: record.reason }
      : record.status === "not_found"
        ? { status: "unknown", reason: "not found, and nothing in its zone answered" }
        : { status: record.status },
  );
}

/** `username` is the identity that was active when the republish started;
 * a result for anyone else is dropped. */
export function noteRepublish(result: MaybeRepublishResult, username: string | undefined): void {
  if (get(activeIdentity)?.username !== username) return;
  if (result.action === "republished") {
    republishError.set(null);
    keyRejected.set(false);
  } else if (result.action === "failed") {
    republishError.set(result.reason);
    if (result.kind === "tsig_rejected") keyRejected.set(true);
  }
}
