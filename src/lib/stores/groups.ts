// Group chats of the unlocked identity. The SDK keeps them in its database;
// this store mirrors the list for the screens.
//
// Changing a group only touches this device. `syncGroups` tells the others.

import { derived, get, writable } from "svelte/store";
import {
  api,
  type GroupChange,
  type GroupFailure,
  type GroupMember,
  type GroupView,
} from "$lib/api";
import { activeIdentity } from "$lib/stores/identity";
import { intros } from "$lib/stores/intros";

/// Most people in one group, with the user.
export const MAX_GROUP_PEOPLE = 20;
const NO_ANSWER_AFTER_SECONDS = 24 * 60 * 60;

export const groups = writable<GroupView[]>([]);
/// Whose groups `groups` holds once read, or null before the first read.
export const groupsLoadedFor = writable<string | null>(null);
/// Who the last `syncGroups` could not reach.
export const groupFailures = writable<GroupFailure[]>([]);

/// Groups of people the user does not know. They wait for an answer.
export const groupInvites = derived(groups, ($groups) =>
  $groups.filter((g) => g.state === "invited"),
);
/// Everything that waits under Requests.
export const requestCount = derived(
  [intros, groupInvites],
  ([$intros, $invites]) => $intros.length + $invites.length,
);

// Goes up when the list is cleared, and with every load. Answers that come
// back late must not replace newer ones, or another identity's.
let session = 0;
let loads = 0;

function currentIdentity(): string {
  const username = get(activeIdentity)?.username;
  if (!username) throw new Error("No identity unlocked.");
  return username;
}

/// Read the groups from this device. Errors propagate.
export async function refreshGroups(): Promise<void> {
  const identity = currentIdentity();
  const start = session;
  const load = ++loads;
  const list = await api.groupsList(identity);
  if (session !== start || loads !== load) return;
  // Runs with every mail check, so leave the screens alone when nothing
  // changed.
  if (JSON.stringify(list) !== JSON.stringify(get(groups))) groups.set(list);
  groupsLoadedFor.set(identity);
}

/// Send what groups still have to say. Meant for the background: problems
/// are logged, and the next call tries again.
export async function syncGroups(): Promise<void> {
  const start = session;
  try {
    const failures = await api.groupsSync(currentIdentity());
    if (session !== start) return;
    groupFailures.set(failures);
    await refreshGroups();
  } catch (err) {
    console.warn("group sync failed", err);
  }
}

// Run `change`, then show it and tell the others. Returns what it returned, or
// null when the user locked or switched meanwhile. The next mail check of that
// identity tells the others then.
async function changing<T>(
  change: (identity: string) => Promise<T>,
): Promise<{ done: T } | null> {
  const start = session;
  const done = await change(currentIdentity());
  if (session !== start) return null;
  // The change is made, whatever comes of showing it.
  await refreshGroups().catch((err) =>
    console.warn("group refresh failed", err),
  );
  if (session !== start) return null;
  void syncGroups();
  return { done };
}

/// Make a group and invite `members`. Returns its id, or null when another
/// identity is active by now.
export async function createGroup(
  name: string,
  members: string[],
): Promise<string | null> {
  const made = await changing((identity) =>
    api.groupCreate(identity, name, members),
  );
  return made?.done.group_id_hex ?? null;
}

/// Returns false when another identity is active by now.
export async function changeGroup(
  groupId: string,
  change: GroupChange,
): Promise<boolean> {
  const made = await changing((identity) =>
    api.groupChange(identity, groupId, change),
  );
  return made !== null;
}

export function clearGroups(): void {
  session += 1;
  groups.set([]);
  groupsLoadedFor.set(null);
  groupFailures.set([]);
}

/// What to say about somebody in the member list, besides their address.
export function memberNotes(
  m: GroupMember,
  now: number,
  couldNotReach = false,
): string[] {
  const notes: string[] = [];
  if (m.is_me) notes.push("you");
  if (m.is_owner) notes.push("made this group");
  if (m.blocked) notes.push("blocked by you");
  if (m.has_left) {
    notes.push("left");
    return notes;
  }
  if (m.key_conflict) {
    notes.push(
      "Your contact with this address has other keys. Nothing is sent to them here.",
    );
  } else if (couldNotReach) {
    notes.push("Could not reach them. Will try again.");
  } else if (m.joined === false) {
    notes.push(
      now - m.added_at >= NO_ANSWER_AFTER_SECONDS
        ? "No answer. Ask them to add you as a contact."
        : "not joined yet",
    );
  }
  return notes;
}
