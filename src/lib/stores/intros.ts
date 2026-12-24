// Pending-intros store. The SDK's quarantine queue holds messages from
// un-pinned senders that the receiver hasn't yet accepted/trusted/blocked.
// `receive_messages` populates the queue server-side on each poll; this
// store mirrors the count + list so the topbar can show a badge and the
// inbox can show a banner without forcing the user onto /intro to discover
// pending work.

import { writable, derived, get } from "svelte/store";
import { api, type IntroView } from "$lib/api";
import { activeIdentity } from "$lib/stores/identity";

export const intros = writable<IntroView[]>([]);
export const introCount = derived(intros, ($i) => $i.length);
/// Whose requests `intros` holds once read, or null before the first read.
export const introsLoadedFor = writable<string | null>(null);

// Refresh the in-memory list from the backend. Identity-change-mid-flight
// guard mirrors the inbox/sent stores so a stale identity's intros never
// clobber the new identity's freshly-loaded list.
//
// Errors propagate to the caller. The `/intro` page surfaces them inline
// in `listError`; the background poller in `+layout.svelte` calls this
// through a `.catch()` that logs + drops, so a transient backend hiccup
// in the badge refresh doesn't block the inbox poll.
// Goes up with every clear, so a read that started before a lock or switch
// cannot land after it, even when the same identity is unlocked again.
let session = 0;

export async function refreshIntros(): Promise<void> {
  const start = session;
  const identityAtStart = get(activeIdentity)?.username ?? null;
  if (identityAtStart === null) {
    intros.set([]);
    introsLoadedFor.set(null);
    return;
  }
  const rows = await api.introList();
  if (session !== start || get(activeIdentity)?.username !== identityAtStart) return;
  intros.set(rows);
  introsLoadedFor.set(identityAtStart);
}

// Drop the in-memory list on lock so a stale count doesn't bleed across
// the identity boundary.
export function clearIntros(): void {
  session += 1;
  intros.set([]);
  introsLoadedFor.set(null);
}
