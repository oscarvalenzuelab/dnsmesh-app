// Active identity store. `null` means no identity unlocked.

import { get, writable } from "svelte/store";
import {
  api,
  errorText,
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

// False when another computer is in use for the active account (or every
// computer was signed out): this one writes nothing, and the banner offers
// "Use it here". True until the host says otherwise.
export const inUseHere = writable<boolean>(true);

// When the node stops accepting this computer's login key, in Unix
// seconds; `null` when unknown.
export const keyExpiresAt = writable<number | null>(null);

export function clearIdentityHealth(): void {
  publishedStatus.set(null);
  identityHealth.set(null);
  republishError.set(null);
  inUseHere.set(true);
  keyExpiresAt.set(null);
}

/** Ask the host whether this computer is the one in use. Local only, no
 * network, so it is cheap to call often. A failed call leaves the last
 * answer in place rather than guessing either way. */
// Each check is numbered so an answer that arrives after a newer check
// started (a renewal, or a switch away and back) is dropped.
let handoverCheck = 0;

export async function refreshHandover(): Promise<void> {
  const who = get(activeIdentity)?.username;
  const mine = ++handoverCheck;
  try {
    const status = await api.handoverStatus();
    if (mine !== handoverCheck || get(activeIdentity)?.username !== who) return;
    inUseHere.set(status.in_use_here);
    keyExpiresAt.set(status.key_expires_at ?? null);
  } catch (err) {
    console.warn("[handover] status check failed:", err);
  }
}

export async function refreshActiveIdentity(): Promise<void> {
  try {
    const info = await api.getIdentityInfo();
    // Another identity's health and republish error do not describe this one.
    if (info?.username !== get(activeIdentity)?.username) clearIdentityHealth();
    activeIdentity.set(info);
    if (info) {
      void refreshHandover();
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
  if (result.action === "republished") republishError.set(null);
  else if (result.action === "failed") republishError.set(result.reason);
  else if (result.action === "not_in_use") inUseHere.set(false);
}
