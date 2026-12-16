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
const { conversations, indexContacts } = await server.ssrLoadModule(
  "/src/lib/stores/conversations.ts",
);
const { getMessageLifetime, setMessageLifetime } = await server.ssrLoadModule(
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
