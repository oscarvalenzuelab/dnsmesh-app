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
const { intros, clearIntros, refreshIntros } = await server.ssrLoadModule("/src/lib/stores/intros.ts");
const { clearGroups, refreshGroups } = await server.ssrLoadModule("/src/lib/stores/groups.ts");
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
const invite = (id) => ({ group_id_hex: id, state: "invited", name: "x", owned: false, owner: "o", members: [] });
const settle = () => new Promise((resolve) => setImmediate(resolve));

let waiting = [];
let invites = [];
beforeEach(() => {
  clearInbox();
  clearIntros();
  clearGroups();
  activeIdentity.set({ username: "alice" });
  waiting = [];
  invites = [];
  api.inboxLoad = async () => [];
  api.groupsList = async () => invites;
  api.introList = async () => waiting;
  api.receiveMessages = async () => ({ messages: [], save_error: null, check_error: null });
});

async function readBoth() {
  await refreshGroups();
  await refreshIntros();
}

function watch(front = () => false) {
  const shown = [];
  const stop = watchRequests({ inFront: front, notify: (n) => shown.push(n) });
  return { shown, stop };
}

test("every check for mail also brings in new requests", async () => {
  waiting = [intro(1)];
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

test("Refresh on the Requests page reports a list it could not read", async () => {
  api.introList = async () => {
    throw new Error("disk says no");
  };
  await assert.rejects(checkForRequests(), /disk says no/);
});

test("a request already waiting at unlock does not notify, a new one notifies once", async () => {
  const { shown, stop } = watch();
  waiting = [intro(1)];
  await readBoth();
  assert.deepEqual(shown, [], "waiting before the first look is not news");
  waiting = [intro(1), intro(2)];
  await refreshIntros();
  assert.equal(shown.length, 1);
  await refreshIntros();
  waiting = [intro(2), intro(1)];
  await refreshIntros();
  assert.equal(shown.length, 1, "the same request notifies once");
  stop();
});

test("requests waiting at unlock do not notify when the group list is read first", async () => {
  const { shown, stop } = watch();
  await refreshGroups();
  waiting = [intro(1)];
  await refreshIntros();
  assert.deepEqual(shown, []);
  stop();
});

test("a new request notifies when the lists were read before watching began", async () => {
  waiting = [intro(1)];
  await readBoth();
  const { shown, stop } = watch();
  waiting = [intro(1), intro(2)];
  await refreshIntros();
  assert.equal(shown.length, 1);
  stop();
});

test("no notification while the app is in front", async () => {
  let front = true;
  const { shown, stop } = watch(() => front);
  await readBoth();
  waiting = [intro(3)];
  await refreshIntros();
  assert.deepEqual(shown, []);
  front = false;
  waiting = [intro(3), intro(4)];
  await refreshIntros();
  assert.equal(shown.length, 1);
  assert.equal(shown[0].title, "New request", "the one seen in front is not told again");
  stop();
});

test("the notification never carries the message", async () => {
  const { shown, stop } = watch();
  await readBoth();
  waiting = [intro(5)];
  await refreshIntros();
  assert.equal(shown.length, 1);
  assert.ok(!JSON.stringify(shown[0]).includes("secret"), JSON.stringify(shown[0]));
  stop();
});

test("each group invite is a request too", async () => {
  const { shown, stop } = watch();
  await readBoth();
  invites = [invite("g1")];
  await refreshGroups();
  assert.equal(shown.length, 1);
  invites = [invite("g1"), invite("g2")];
  await refreshGroups();
  assert.equal(shown.length, 2, "each invite is its own request");
  stop();
});

test("another identity's waiting requests are not news after a switch", async () => {
  const { shown, stop } = watch();
  await readBoth();
  clearIntros();
  clearGroups();
  activeIdentity.set({ username: "bob" });
  await refreshGroups();
  waiting = [intro(9)];
  await refreshIntros();
  assert.deepEqual(shown, []);
  waiting = [intro(9), intro(10)];
  await refreshIntros();
  assert.equal(shown.length, 1);
  stop();
});

test("invites waiting at unlock do not notify when the request list is read first", async () => {
  const { shown, stop } = watch();
  await refreshIntros();
  invites = [invite("g1")];
  await refreshGroups();
  assert.deepEqual(shown, []);
  stop();
});

test("a new request notifies when the other list could not be read yet", async () => {
  const { shown, stop } = watch();
  await refreshIntros();
  waiting = [intro(1)];
  await refreshIntros();
  assert.equal(shown.length, 1);
  stop();
});

test("a read from before a switch and back does not land", async () => {
  const slow = Promise.withResolvers();
  api.introList = () => slow.promise;
  const old = refreshIntros();
  clearIntros();
  activeIdentity.set({ username: "bob" });
  activeIdentity.set({ username: "alice" });
  api.introList = async () => [intro(2)];
  await refreshIntros();
  slow.resolve([]);
  await old;
  assert.deepEqual(get(intros).map((i) => i.intro_id), [2]);
});
