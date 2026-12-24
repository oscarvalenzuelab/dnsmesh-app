// Derived view that turns the raw inbox + sent rows into per-contact
// conversations. Keyed by the contact's full address when the sender's key
// belongs to a pinned contact, by `label:user@host` for other senders whose
// address was verified, and by one "unknown senders" bucket for the rest.
// Sent messages go by the address they were sent to. Every group has a thread
// of its own, whoever wrote the messages.

import { derived, type Readable } from "svelte/store";
import { contacts } from "$lib/stores/contacts";
import { groups } from "$lib/stores/groups";
import { inbox } from "$lib/stores/inbox";
import { sent, type SentRow } from "$lib/stores/sent";
import type { ContactView, GroupView, InboxRow } from "$lib/api";

export const UNKNOWN_KEY = "__unknown__";

/// Full address of a contact, lowercased so it can be compared.
export function addressKey(c: { username: string; domain: string }): string {
  return `${c.username}@${c.domain}`.toLowerCase();
}

export function groupKey(groupId: string): string {
  return `group:${groupId}`;
}

/// Contacts by full address and by bare username. A username that several
/// contacts share maps to `null`, because it does not say which one is meant.
export function indexContacts(
  all: ContactView[],
): Map<string, ContactView | null> {
  const index = new Map<string, ContactView | null>();
  for (const c of all) {
    index.set(addressKey(c), c);
    const username = c.username.toLowerCase();
    index.set(username, index.has(username) ? null : c);
  }
  return index;
}

export interface ChatMessage {
  msg_id_hex: string;
  timestamp: number;
  plaintext_utf8: string;
  direction: "in" | "out";
  read: boolean;
  // Only set for incoming messages from unpinned senders (when the
  // contact lookup misses) so the thread can show the raw SPK.
  sender_spk_hex?: string;
  // Group messages only: who wrote it, and whether that address is a contact
  // with other keys.
  sender?: string;
  key_conflict?: boolean;
  // Own group messages only: whose copy did not go out.
  not_sent_to?: string[];
  // Own messages only: false when it went without forward secrecy.
  forward_secret?: boolean;
}

export interface Conversation {
  key: string;
  // Display label. For pinned contacts: `username@domain`. For the
  // unknown bucket: "Unknown senders".
  label: string;
  username: string | null; // null for unknown bucket
  domain: string | null;
  contact: ContactView | null;
  // Set for a group chat. `group` is null when the group is not known here,
  // for example because its list has not been read yet.
  groupId: string | null;
  group: GroupView | null;
  messages: ChatMessage[];
  lastTimestamp: number;
  unread: number;
  preview: string;
}

function previewFromBody(body: string): string {
  const trimmed = body.replace(/\s+/g, " ").trim();
  if (trimmed.length <= 80) return trimmed;
  return trimmed.slice(0, 80) + "…";
}

function inToMessage(
  row: InboxRow,
  contact: ContactView | null,
): ChatMessage {
  return {
    msg_id_hex: row.msg_id_hex,
    timestamp: row.timestamp,
    plaintext_utf8: row.plaintext_utf8,
    direction: "in",
    read: row.read,
    sender_spk_hex: contact ? undefined : row.sender_signing_pk_hex,
  };
}

function outToMessage(row: SentRow): ChatMessage {
  return {
    msg_id_hex: row.msg_id_hex,
    timestamp: row.timestamp,
    plaintext_utf8: row.plaintext_utf8,
    direction: "out",
    read: true,
    forward_secret: row.forward_secret ?? undefined,
  };
}

export const conversations: Readable<Conversation[]> = derived(
  [inbox, sent, contacts, groups],
  ([$inbox, $sent, $contacts, $groups]) => {
    const bySpk = new Map<string, ContactView>();
    const byAddress = indexContacts($contacts);
    for (const c of $contacts) {
      bySpk.set(c.ed25519_signing_public_key_hex.toLowerCase(), c);
    }

    const buckets = new Map<string, Conversation>();

    function ensureBucket(
      key: string,
      label: string,
      username: string | null,
      domain: string | null,
      contact: ContactView | null,
    ): Conversation {
      const existing = buckets.get(key);
      if (existing) return existing;
      const fresh: Conversation = {
        key,
        label,
        username,
        domain,
        contact,
        groupId: null,
        group: null,
        messages: [],
        lastTimestamp: 0,
        unread: 0,
        preview: "",
      };
      buckets.set(key, fresh);
      return fresh;
    }

    const groupsById = new Map($groups.map((g) => [g.group_id_hex, g]));
    function groupBucket(groupId: string): Conversation {
      const group = groupsById.get(groupId) ?? null;
      const bucket = ensureBucket(
        groupKey(groupId),
        group?.name ?? "Group",
        null,
        null,
        null,
      );
      bucket.groupId = groupId;
      bucket.group = group;
      return bucket;
    }

    // A group the user is in has a thread before anybody writes. One that
    // ended stays only as long as there is something to read.
    for (const group of $groups) {
      if (group.state === "joined") groupBucket(group.group_id_hex);
    }

    for (const row of $inbox) {
      if (row.group) {
        groupBucket(row.group.group_id_hex).messages.push({
          ...inToMessage(row, null),
          sender_spk_hex: undefined,
          sender: row.group.sender,
          key_conflict: row.group.key_conflict,
        });
        continue;
      }
      const spk = row.sender_signing_pk_hex.toLowerCase();
      // One person can be pinned at two addresses with the same key. The
      // verified label says which address this message came from.
      const labelled = row.sender_label
        ? byAddress.get(row.sender_label.toLowerCase())
        : null;
      const contact =
        labelled?.ed25519_signing_public_key_hex.toLowerCase() === spk
          ? labelled
          : (bySpk.get(spk) ?? null);
      if (contact) {
        const bucket = ensureBucket(
          addressKey(contact),
          `${contact.username}@${contact.domain}`,
          contact.username,
          contact.domain,
          contact,
        );
        bucket.messages.push(inToMessage(row, contact));
      } else if (row.sender_label) {
        // Unpinned sender, but the DMPv2 envelope was SPK-verified —
        // bucket per label so messages from the same first-contact
        // sender group together. The "Unknown senders" catch-all
        // stays for v1 (no envelope) or envelope-without-trust
        // cases.
        const label = row.sender_label;
        const at = label.indexOf("@");
        const username = at > 0 ? label.slice(0, at) : label;
        const domain = at > 0 ? label.slice(at + 1) : null;
        const bucket = ensureBucket(
          `label:${label.toLowerCase()}`,
          label,
          username,
          domain,
          null,
        );
        bucket.messages.push(inToMessage(row, null));
      } else {
        const bucket = ensureBucket(
          UNKNOWN_KEY,
          "Unknown senders",
          null,
          null,
          null,
        );
        bucket.messages.push(inToMessage(row, null));
      }
    }

    for (const row of $sent) {
      if (row.group) {
        groupBucket(row.group.group_id_hex).messages.push({
          ...outToMessage(row),
          not_sent_to: row.group.not_sent_to,
        });
        continue;
      }
      const recipient = row.recipient.toLowerCase();
      const contact = byAddress.get(recipient) ?? null;
      const [username, domain] = recipient.split("@");
      const bucket = contact
        ? ensureBucket(
            addressKey(contact),
            `${contact.username}@${contact.domain}`,
            contact.username,
            contact.domain,
            contact,
          )
        : ensureBucket(recipient, recipient, username, domain ?? null, null);
      bucket.messages.push(outToMessage(row));
    }

    const list: Conversation[] = [];
    for (const bucket of buckets.values()) {
      bucket.messages.sort((a, b) => a.timestamp - b.timestamp);
      const last = bucket.messages[bucket.messages.length - 1];
      const addedToGroup =
        bucket.group?.members.find((m) => m.is_me)?.added_at ?? 0;
      bucket.lastTimestamp = last ? last.timestamp : addedToGroup;
      bucket.unread = bucket.messages.filter(
        (m) => m.direction === "in" && !m.read,
      ).length;
      bucket.preview = last ? previewFromBody(last.plaintext_utf8) : "";
      list.push(bucket);
    }

    list.sort((a, b) => b.lastTimestamp - a.lastTimestamp);
    return list;
  },
);
