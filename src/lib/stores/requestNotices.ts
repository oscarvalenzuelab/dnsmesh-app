// Tells the user when a new request arrives: a first message from someone
// new, or an invite to a group. Each request is told once, only while the
// app is not in front, and never with the message itself.

import { derived, get } from "svelte/store";
import { intros } from "$lib/stores/intros";
import { groupInvites } from "$lib/stores/groups";
import { activeIdentity } from "$lib/stores/identity";

export interface RequestNotice {
  title: string;
  body: string;
}

export interface WatchOptions {
  /// Whether the user can see the app right now.
  inFront: () => boolean;
  notify: (notice: RequestNotice) => void;
}

const requestKeys = derived([intros, groupInvites], ([$intros, $invites]) => [
  ...$intros.map((i) => `intro:${i.intro_id}`),
  ...$invites.map((g) => `group:${g.group_id_hex}`),
]);

export function noticeFor(count: number): RequestNotice {
  return {
    title: count === 1 ? "New message request" : `${count} new message requests`,
    body: "Someone new wants to talk to you. Open DNSMesh to answer.",
  };
}

/// Watch the requests of whichever identity is unlocked. What is waiting
/// when the app first looks is not news: it was already there. Returns a
/// function that stops watching.
export function watchRequests(opts: WatchOptions): () => void {
  // Null until the first look for this identity.
  let known: Set<string> | null = null;
  let owner = get(activeIdentity)?.username ?? null;
  let first = true;
  const stopIdentity = activeIdentity.subscribe((a) => {
    const username = a?.username ?? null;
    if (username !== owner) {
      owner = username;
      known = null;
    }
  });
  const stopKeys = requestKeys.subscribe((keys) => {
    // The value at subscribe time is whatever was there already.
    if (first) {
      first = false;
      return;
    }
    if (known === null) {
      known = new Set(keys);
      return;
    }
    const fresh = keys.filter((k) => !known!.has(k));
    for (const k of fresh) known.add(k);
    if (fresh.length > 0 && !opts.inFront()) opts.notify(noticeFor(fresh.length));
  });
  return () => {
    stopKeys();
    stopIdentity();
  };
}
