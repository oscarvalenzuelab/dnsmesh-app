import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { get } from "svelte/store";

const saved = new Map();
globalThis.localStorage = {
  getItem: (k) => saved.get(k) ?? null,
  setItem: (k, v) => void saved.set(k, v),
  removeItem: (k) => void saved.delete(k),
};

const server = await createServer({
  configFile: false,
  resolve: { alias: { $lib: fileURLToPath(new URL("../src/lib", import.meta.url)) } },
  server: { middlewareMode: true, ws: false, hmr: false, watch: null },
});
after(() => server.close());
const { contacts } = await server.ssrLoadModule("/src/lib/stores/contacts.ts");
const { inbox } = await server.ssrLoadModule("/src/lib/stores/inbox.ts");
const { sent } = await server.ssrLoadModule("/src/lib/stores/sent.ts");
const { groups } = await server.ssrLoadModule("/src/lib/stores/groups.ts");
const { conversations, groupKey, indexContacts } = await server.ssrLoadModule(
  "/src/lib/stores/conversations.ts",
);
const {
  getGroupMessageLifetime,
  getMessageLifetime,
  setGroupMessageLifetime,
  setMessageLifetime,
} = await server.ssrLoadModule(
  "/src/lib/messageLifetime.ts",
);

const contact = (username, domain, key) => ({
  username,
  domain,
  x25519_public_key_hex: key,
  ed25519_signing_public_key_hex: key,
});
const anaA = contact("ana", "a.zone", "aa");
const anaB = contact("ana", "b.zone", "bb");
const bob = contact("bob", "a.zone", "cc");
let nextId = 0;
const outgoing = (recipient, plaintext_utf8) => ({
  msg_id_hex: String(nextId++),
  recipient,
  timestamp: nextId,
  plaintext_utf8,
});
const chats = () =>
  Object.fromEntries(
    get(conversations).map((c) => [c.key, c.messages.map((m) => m.plaintext_utf8)]),
  );

beforeEach(() => {
  contacts.set([anaA, anaB, bob]);
  inbox.set([]);
  sent.set([]);
  groups.set([]);
});

test("two contacts with one username have separate chats", () => {
  inbox.set([
    { msg_id_hex: "i1", sender_signing_pk_hex: "AA", timestamp: 1, plaintext_utf8: "from a", read: true },
    { msg_id_hex: "i2", sender_signing_pk_hex: "bb", timestamp: 1, plaintext_utf8: "from b", read: true },
  ]);
  sent.set([outgoing("ana@a.zone", "to a"), outgoing("Ana@B.zone", "to b")]);
  assert.deepEqual(chats(), {
    "ana@a.zone": ["from a", "to a"],
    "ana@b.zone": ["from b", "to b"],
  });
});

test("an old row without a node joins a chat only when one contact fits", () => {
  sent.set([outgoing("bob", "clear"), outgoing("ana", "unclear")]);
  assert.deepEqual(chats(), { "bob@a.zone": ["clear"], ana: ["unclear"] });
  const unclear = get(conversations).find((c) => c.key === "ana");
  assert.equal(unclear.contact, null);
  assert.equal(unclear.domain, null);
});

test("one key pinned at two addresses follows the verified address", () => {
  contacts.set([anaA, contact("ana", "c.zone", "aa")]);
  const from = (id, label) => ({
    msg_id_hex: id, sender_signing_pk_hex: "aa", sender_label: label,
    timestamp: 1, plaintext_utf8: label, read: true,
  });
  inbox.set([from("k1", "ana@a.zone"), from("k2", "ana@c.zone")]);
  assert.deepEqual(chats(), {
    "ana@a.zone": ["ana@a.zone"],
    "ana@c.zone": ["ana@c.zone"],
  });
});

test("a message sent to someone who is not a contact keeps the full address", () => {
  contacts.set([]);
  sent.set([outgoing("bob@a.zone", "hi")]);
  const [chat] = get(conversations);
  assert.deepEqual([chat.username, chat.domain, chat.contact], ["bob", "a.zone", null]);
});

test("a bare username stays unclear however many contacts share it", () => {
  const index = indexContacts([anaA, anaB, contact("ana", "c.zone", "dd")]);
  assert.equal(index.get("ana"), null);
  assert.equal(index.get("ana@b.zone"), anaB);
  assert.equal(indexContacts([bob]).get("bob"), bob);
});

test("message lifetime is one hour unless a listed choice was saved", () => {
  assert.equal(getMessageLifetime("alice"), 3600);
  setMessageLifetime("alice", 85800);
  assert.equal(getMessageLifetime("alice"), 85800);
  assert.equal(getMessageLifetime("bob"), 3600);
  setMessageLifetime("alice", 5);
  assert.equal(getMessageLifetime("alice"), 3600);
});

const group = (id, state, added_at = 5) => ({
  group_id_hex: id,
  name: `Group ${id}`,
  state,
  owned: false,
  owner: "ana@a.zone",
  members: [{ address: "me@a.zone", is_me: true, added_at, has_left: false }],
});
const toGroup = (group_id_hex, not_sent_to = []) => ({
  ...outgoing("", "mine"),
  group: { group_id_hex, not_sent_to },
});
const fromGroup = (group_id_hex, sender, key) => ({
  msg_id_hex: String(nextId++),
  sender_signing_pk_hex: key,
  sender_label: sender,
  timestamp: nextId,
  plaintext_utf8: `from ${sender}`,
  read: false,
  group: { group_id_hex, message_id_hex: "m", sender, key_conflict: false },
});

test("a group message goes to the group, also from a contact", () => {
  groups.set([group("g1", "joined")]);
  inbox.set([
    fromGroup("g1", "ana@a.zone", "aa"),
    fromGroup("g1", "kim@c.zone", "ee"),
    { msg_id_hex: "p", sender_signing_pk_hex: "aa", timestamp: 1, plaintext_utf8: "private", read: true, group: null },
  ]);
  sent.set([toGroup("g1", ["kim@c.zone"])]);
  assert.deepEqual(chats(), {
    [groupKey("g1")]: ["from ana@a.zone", "from kim@c.zone", "mine"],
    "ana@a.zone": ["private"],
  });
  const chat = get(conversations)[0];
  assert.equal(chat.label, "Group g1");
  assert.equal(chat.unread, 2);
  assert.deepEqual(
    chat.messages.map((m) => m.sender),
    ["ana@a.zone", "kim@c.zone", undefined],
  );
  assert.deepEqual(chat.messages[2].not_sent_to, ["kim@c.zone"]);
});

test("a group shows when the user is in it, or when it has messages", () => {
  groups.set([
    group("in", "joined", 70),
    group("asked", "invited"),
    group("over", "closed"),
    group("gone", "left"),
  ]);
  assert.deepEqual(get(conversations).map((c) => c.key), [groupKey("in")]);
  assert.equal(get(conversations)[0].lastTimestamp, 70);

  sent.set([toGroup("over"), toGroup("unknown")]);
  const shown = Object.fromEntries(get(conversations).map((c) => [c.groupId, c.group?.state]));
  assert.deepEqual(shown, { in: "joined", over: "closed", unknown: undefined });
});

test("group messages wait a day unless the user changed it", () => {
  assert.equal(getGroupMessageLifetime("zoe"), 85_800);
  setGroupMessageLifetime("zoe", 3600);
  setMessageLifetime("zoe", 21_600);
  assert.equal(getGroupMessageLifetime("zoe"), 3600);
  assert.equal(getMessageLifetime("zoe"), 21_600);
  assert.equal(getGroupMessageLifetime("max"), 85_800);
});
