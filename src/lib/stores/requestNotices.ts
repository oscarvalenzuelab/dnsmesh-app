// Tells the user when a new request arrives: a first message from someone
// new, or an invite to a group. A request is told about once, only while
// the app is not in front, and never with the message itself. New ones that
// come in one read of a list share a notification.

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

// Each list of the unlocked identity, or null until it is read for that
// identity. Before that, an empty list says nothing.
const requestState = derived(
  [intros, groupInvites, introsLoadedFor, groupsLoadedFor, activeIdentity],
  ([$intros, $invites, $introsFor, $groupsFor, $identity]) => {
    const owner = $identity?.username ?? null;
    return {
      owner,
      lists: [
        owner !== null && $introsFor === owner
          ? $intros.map((i) => `intro:${i.intro_id}`)
          : null,
        owner !== null && $groupsFor === owner
          ? $invites.map((g) => `group:${g.group_id_hex}`)
          : null,
      ],
    };
  },
);

export function noticeFor(count: number): RequestNotice {
  return {
    title: count === 1 ? "New request" : `${count} new requests`,
    body: "Open DNSMesh to see who wrote.",
  };
}

/// Watch the requests of whichever identity is unlocked. What a list holds
/// the first time it is read for an identity is not news: it was already
/// there. Returns a function that stops watching.
export function watchRequests(opts: WatchOptions): () => void {
  let owner: string | null = null;
  // Per list, null until that list is read for `owner`.
  let known: (Set<string> | null)[] = [null, null];
  return requestState.subscribe((state) => {
    if (state.owner !== owner) {
      owner = state.owner;
      known = [null, null];
    }
    let fresh = 0;
    state.lists.forEach((keys, i) => {
      if (keys === null) return;
      const seen = known[i];
      if (seen === null) {
        known[i] = new Set(keys);
        return;
      }
      for (const k of keys) {
        if (seen.has(k)) continue;
        seen.add(k);
        fresh += 1;
      }
    });
    if (fresh > 0 && !opts.inFront()) opts.notify(noticeFor(fresh));
  });
}
