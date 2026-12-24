// Tells the user when a new request arrives: a first message from someone
// new, or an invite to a group. A request is told about once, in one
// notification with any others that came in the same check, only while the
// app is not in front, and never with the message itself.

import { derived } from "svelte/store";
import { intros, introsLoadedFor } from "$lib/stores/intros";
import { groupInvites, groupsLoadedFor } from "$lib/stores/groups";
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

// The requests of the unlocked identity, and whether both lists have been
// read for it. Before that, an empty list says nothing.
const requestState = derived(
  [intros, groupInvites, introsLoadedFor, groupsLoadedFor, activeIdentity],
  ([$intros, $invites, $introsFor, $groupsFor, $identity]) => {
    const owner = $identity?.username ?? null;
    return {
      owner,
      ready: owner !== null && $introsFor === owner && $groupsFor === owner,
      keys: [
        ...$intros.map((i) => `intro:${i.intro_id}`),
        ...$invites.map((g) => `group:${g.group_id_hex}`),
      ],
    };
  },
);

export function noticeFor(count: number): RequestNotice {
  return {
    title: count === 1 ? "New request" : `${count} new requests`,
    body: "Open DNSMesh to see who it is from.",
  };
}

/// Watch the requests of whichever identity is unlocked. What is waiting
/// once both lists are first read for an identity is not news: it was
/// already there. Returns a function that stops watching.
export function watchRequests(opts: WatchOptions): () => void {
  let owner: string | null = null;
  // Null until both lists are read for `owner`.
  let known: Set<string> | null = null;
  return requestState.subscribe((state) => {
    if (state.owner !== owner) {
      owner = state.owner;
      known = null;
    }
    if (!state.ready) return;
    if (known === null) {
      known = new Set(state.keys);
      return;
    }
    const seen = known;
    const fresh = state.keys.filter((k) => !seen.has(k));
    for (const k of fresh) seen.add(k);
    if (fresh.length > 0 && !opts.inFront()) opts.notify(noticeFor(fresh.length));
  });
}
