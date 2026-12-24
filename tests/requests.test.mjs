import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { get } from "svelte/store";

const server = await createServer({
  configFile: false,
  resolve: { alias: { $lib: fileURLToPath(new URL("../src/lib", import.meta.url)) } },
  server: { middlewareMode: true, ws: false, hmr: false, watch: null },
});
after(() => server.close());
const { api } = await server.ssrLoadModule("/src/lib/api.ts");
const { activeIdentity } = await server.ssrLoadModule("/src/lib/stores/identity.ts");
const { intros, clearIntros } = await server.ssrLoadModule("/src/lib/stores/intros.ts");
const { groups, clearGroups } = await server.ssrLoadModule("/src/lib/stores/groups.ts");
const { pollInbox, clearInbox, checkForRequests } = await server.ssrLoadModule("/src/lib/stores/inbox.ts");
const { watchRequests } = await server.ssrLoadModule("/src/lib/stores/requestNotices.ts");

const intro = (intro_id) => ({
  intro_id,
  sender_spk_hex: "ab",
  sender_label: null,
  msg_id_hex: `m${intro_id}`,
  plaintext_utf8: "secret words",
  plaintext_bytes: [],
  received_at: 0,
  expires_at: 0,
});
const settle = () => new Promise((resolve) => setImmediate(resolve));

beforeEach(() => {
  clearInbox();
  clearIntros();
  clearGroups();
  activeIdentity.set({ username: "alice" });
  api.inboxLoad = async () => [];
  api.groupList = async () => [];
  api.introList = async () => [];
  api.receiveMessages = async () => ({ messages: [], save_error: null, check_error: null });
});

test("every check for mail also brings in new requests", async () => {
  api.introList = async () => [intro(1)];
  await pollInbox();
  await settle();
  assert.deepEqual(get(intros).map((i) => i.intro_id), [1]);
});

test("Refresh on the Requests page checks for new mail first", async () => {
  const order = [];
  api.receiveMessages = async () => {
    order.push("mail");
    return { messages: [], save_error: null, check_error: null };
  };
  api.introList = async () => {
    order.push("list");
    return [intro(7)];
  };
  await checkForRequests();
  assert.equal(order[0], "mail");
  assert.deepEqual(get(intros).map((i) => i.intro_id), [7]);
});

test("a request already waiting at unlock does not notify, a new one notifies once", async () => {
  const shown = [];
  const stop = watchRequests({ inFront: () => false, notify: (n) => shown.push(n) });
  intros.set([intro(1)]);
  assert.deepEqual(shown, [], "waiting before the first look is not news");
  intros.set([intro(1), intro(2)]);
  assert.equal(shown.length, 1);
  intros.set([intro(1), intro(2)]);
  intros.set([intro(2), intro(1)]);
  assert.equal(shown.length, 1, "the same request notifies once");
  stop();
});

test("no notification while the app is in front", async () => {
  const shown = [];
  let front = true;
  const stop = watchRequests({ inFront: () => front, notify: (n) => shown.push(n) });
  intros.set([]);
  intros.set([intro(3)]);
  assert.deepEqual(shown, []);
  front = false;
  intros.set([intro(3), intro(4)]);
  assert.equal(shown.length, 1);
  stop();
});

test("the notification never carries the message", async () => {
  const shown = [];
  const stop = watchRequests({ inFront: () => false, notify: (n) => shown.push(n) });
  intros.set([]);
  intros.set([intro(5)]);
  assert.equal(shown.length, 1);
  assert.ok(!JSON.stringify(shown[0]).includes("secret"), JSON.stringify(shown[0]));
  stop();
});

test("a group invite is a request too", async () => {
  const shown = [];
  const stop = watchRequests({ inFront: () => false, notify: (n) => shown.push(n) });
  const invite = (id) => ({ group_id_hex: id, state: "invited", name: "x", owned: false, owner: "o", members: [] });
  groups.set([]);
  groups.set([invite("g1")]);
  assert.equal(shown.length, 1);
  groups.set([invite("g1"), invite("g2")]);
  assert.equal(shown.length, 2, "each invite is its own request");
  stop();
});

test("another identity's waiting requests are not news after a switch", async () => {
  const shown = [];
  const stop = watchRequests({ inFront: () => false, notify: (n) => shown.push(n) });
  intros.set([]);
  clearIntros();
  activeIdentity.set({ username: "bob" });
  intros.set([intro(9)]);
  assert.deepEqual(shown, []);
  intros.set([intro(9), intro(10)]);
  assert.equal(shown.length, 1);
  stop();
});
