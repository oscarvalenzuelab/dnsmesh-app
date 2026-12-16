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
const { inbox, clearInbox, hydrateInbox, pollInbox, markRead } =
  await server.ssrLoadModule("/src/lib/stores/inbox.ts");

beforeEach(() => {
  clearInbox();
  activeIdentity.set({ username: "alice" });
  api.inboxLoad = async () => [];
});

test("overlapping polls share a pull and empty results leave subscribers idle", async () => {
  let pulls = 0;
  api.receiveMessages = async () => { pulls++; return []; };
  let calls = 0;
  const unsubscribe = inbox.subscribe(() => calls++);
  await Promise.all([pollInbox(), pollInbox(), pollInbox()]);
  assert.equal(pulls, 1);
  assert.equal(calls, 1); // initial subscription only
  unsubscribe();
});

test("a slow disk load cannot overwrite a fresh batch", async () => {
  const disk = Promise.withResolvers();
  api.inboxLoad = () => disk.promise;
  api.receiveMessages = async () =>
    ["old", "a", "b", "b"].map((msg_id_hex) => ({ msg_id_hex }));
  const load = hydrateInbox();
  const poll = pollInbox();
  await new Promise((resolve) => setImmediate(resolve));
  disk.resolve([{ msg_id_hex: "old", read: true }]);
  await Promise.all([load, poll]);
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["b", "a", "old"]);
  assert.equal(get(inbox)[2].read, true);
});

test("a pull that outlives a lock still shows its messages after reopening", async () => {
  const delayed = Promise.withResolvers();
  api.receiveMessages = () => delayed.promise;
  const old = pollInbox();
  clearInbox();
  api.receiveMessages = async () => [{ msg_id_hex: "new" }];
  assert.equal(await pollInbox(), 1);
  // The backend saved the old pull's message, so it is on disk by now.
  api.inboxLoad = async () => [{ msg_id_hex: "new" }, { msg_id_hex: "late" }];
  delayed.resolve([{ msg_id_hex: "late" }]);
  assert.equal(await old, 0);
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["new", "late"]);
});

test("a pull that outlives an identity switch leaves the new inbox alone", async () => {
  const delayed = Promise.withResolvers();
  api.receiveMessages = () => delayed.promise;
  const old = pollInbox();
  clearInbox();
  activeIdentity.set({ username: "bob" });
  let loads = 0;
  api.inboxLoad = async () => { loads++; return []; };
  delayed.resolve([{ msg_id_hex: "for-alice" }]);
  assert.equal(await old, 0);
  assert.equal(loads, 0);
  assert.deepEqual(get(inbox), []);
});

test("100 read receipts produce one store update and one persistence call", async () => {
  const ids = Array.from({ length: 100 }, (_, i) => String(i));
  inbox.set([...ids, "other"].map((msg_id_hex) => ({ msg_id_hex, read: false })));
  const writes = [];
  api.inboxMarkRead = async (batch) => { writes.push(batch); };
  let calls = 0;
  const unsubscribe = inbox.subscribe(() => calls++);
  await markRead(ids);
  unsubscribe();
  assert.equal(calls, 2);
  assert.deepEqual(writes, [ids]);
  assert.deepEqual(get(inbox).filter((r) => !r.read).map((r) => r.msg_id_hex), ["other"]);
});
