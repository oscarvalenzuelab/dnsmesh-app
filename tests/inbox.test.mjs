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
const { inbox, inboxError, inboxSaveError, inboxCheckWarning, clearInbox, deleteMessages, hydrateInbox, pollInbox, markRead } =
  await server.ssrLoadModule("/src/lib/stores/inbox.ts");

const pulled = (...ids) => ({
  messages: ids.map((msg_id_hex) => ({ msg_id_hex })),
  save_error: null,
  check_error: null,
});

beforeEach(() => {
  clearInbox();
  activeIdentity.set({ username: "alice" });
  api.inboxLoad = async () => [];
});

test("overlapping polls share a pull and empty results leave subscribers idle", async () => {
  let pulls = 0;
  api.receiveMessages = async () => { pulls++; return pulled(); };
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
    pulled("old", "a", "b", "b");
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
  api.receiveMessages = async () => pulled("new");
  assert.equal(await pollInbox(), 1);
  // The backend saved the old pull's message, so it is on disk by now.
  api.inboxLoad = async () => [{ msg_id_hex: "new" }, { msg_id_hex: "late" }];
  delayed.resolve(pulled("late"));
  assert.equal(await old, 0);
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["new", "late"]);
});

test("a pull that outlives an identity switch leaves the new inbox alone", async () => {
  const delayed = Promise.withResolvers();
  api.receiveMessages = () => delayed.promise;
  const old = pollInbox();
  clearInbox();
  activeIdentity.set({ username: "bob" });
  api.inboxLoad = async () => [{ msg_id_hex: "for-bob" }];
  delayed.resolve(pulled("for-alice"));
  assert.equal(await old, 0);
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["for-bob"]);
});

test("a message deleted during a check does not come back", async () => {
  const delayed = Promise.withResolvers();
  api.receiveMessages = () => delayed.promise;
  api.inboxDelete = async () => {};
  // The backend saves before the check ends, so a reload can show it early.
  api.inboxLoad = async () => [{ msg_id_hex: "aa" }, { msg_id_hex: "bb" }];
  const poll = pollInbox();
  await hydrateInbox();
  await deleteMessages(["AA"]);
  delayed.resolve(pulled("aa", "bb"));
  await poll;
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["bb"]);
  await hydrateInbox();
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["bb"]);
});

test("messages that could not be saved are shown with a warning", async () => {
  api.receiveMessages = async () => ({ ...pulled("a"), save_error: "disk full" });
  assert.equal(await pollInbox(), 1);
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["a"]);
  assert.equal(get(inboxSaveError), "disk full");
});

test("the could-not-save warning stays through later checks until a lock", async () => {
  api.receiveMessages = async () => ({ ...pulled("a"), save_error: "disk full" });
  await pollInbox();
  api.receiveMessages = async () => pulled();
  await pollInbox();
  api.receiveMessages = async () => pulled("b");
  await pollInbox();
  await hydrateInbox();
  assert.equal(get(inboxSaveError), "disk full");
  clearInbox();
  assert.equal(get(inboxSaveError), null);
});

test("a check that could not look at some messages says so until a check that could", async () => {
  const reason = "Some messages could not be checked: lookup timed out. They will be tried again.";
  api.receiveMessages = async () => ({ ...pulled("a"), check_error: reason });
  assert.equal(await pollInbox(), 1);
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["a"]);
  assert.equal(get(inboxCheckWarning), reason);
  assert.equal(get(inboxError), null);
  // Also when that check brought nothing new.
  api.receiveMessages = async () => ({ ...pulled(), check_error: reason });
  await pollInbox();
  assert.equal(get(inboxCheckWarning), reason);
  api.receiveMessages = async () => pulled();
  await pollInbox();
  assert.equal(get(inboxCheckWarning), null);
});

test("the could-not-check warning goes with a lock and does not follow a switch", async () => {
  api.receiveMessages = async () => ({ ...pulled(), check_error: "for alice" });
  await pollInbox();
  clearInbox();
  assert.equal(get(inboxCheckWarning), null);
  const delayed = Promise.withResolvers();
  api.receiveMessages = () => delayed.promise;
  const old = pollInbox();
  clearInbox();
  activeIdentity.set({ username: "bob" });
  delayed.resolve({ ...pulled(), check_error: "for alice" });
  await old;
  assert.equal(get(inboxCheckWarning), null);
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
