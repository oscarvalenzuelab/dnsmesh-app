// Deleting an identity from this computer, after removing its records from
// DNS when the user asks for that.

import { api, errorText } from "$lib/api";
import { refreshActiveIdentity } from "$lib/stores/identity";
import { clearInbox } from "$lib/stores/inbox";
import { clearSent } from "$lib/stores/sent";
import { contacts } from "$lib/stores/contacts";

export type DeleteOutcome =
  /** Gone from this computer. */
  | { kind: "deleted" }
  /** DNS could not be cleaned. Nothing was deleted; the user may go on anyway. */
  | { kind: "dns_failed"; message: string }
  /** Some records may still be published. Nothing was deleted; the user may go on anyway. */
  | { kind: "dns_partial"; left: string[] }
  /** The delete itself failed. */
  | { kind: "failed"; message: string };

export interface DeleteArgs {
  username: string;
  /** The identity is the one unlocked right now. */
  wasActive: boolean;
  /** Remove its records from DNS before deleting it here. Needs `wasActive`. */
  removeFromDns: boolean;
}

/// The name typed to confirm a delete matches the identity's own.
export function nameConfirmed(typed: string, name: string): boolean {
  return typed.trim() === name;
}

export async function deleteIdentity(args: DeleteArgs): Promise<DeleteOutcome> {
  if (args.removeFromDns) {
    if (!args.wasActive) {
      return { kind: "failed", message: "Open this identity first to remove its records from DNS." };
    }
    try {
      const out = await api.unpublishActiveIdentity();
      if (out.left.length > 0) return { kind: "dns_partial", left: out.left };
    } catch (err) {
      return { kind: "dns_failed", message: errorText(err) };
    }
  }
  try {
    await api.deleteIdentity(args.username);
  } catch (err) {
    return { kind: "failed", message: errorText(err) };
  }
  if (args.wasActive) {
    clearInbox();
    clearSent();
    contacts.set([]);
  }
  await refreshActiveIdentity();
  return { kind: "deleted" };
}
