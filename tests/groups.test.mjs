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
const { intros } = await server.ssrLoadModule("/src/lib/stores/intros.ts");
const { sent, hydrateSent, showSent, clearSent } = await server.ssrLoadModule(
  "/src/lib/stores/sent.ts",
);
const { inbox, pollInbox, clearInbox } = await server.ssrLoadModule("/src/lib/stores/inbox.ts");
const {
  changeGroup,
  clearGroups,
  createGroup,
  groupFailures,
  groupInvites,
  groups,
  memberNotes,
  refreshGroups,
  requestCount,
  syncGroups,
} = await server.ssrLoadModule("/src/lib/stores/groups.ts");

const group = (group_id_hex, state = "joined") => ({ group_id_hex, state, members: [] });
const settle = () => new Promise((resolve) => setImmediate(resolve));

beforeEach(() => {
  clearGroups();
  clearInbox();
  intros.set([]);
  activeIdentity.set({ username: "alice" });
  api.groupsList = async () => [];
  api.groupsSync = async () => [];
});

test("a late answer does not replace a newer list", async () => {
  const slow = Promise.withResolvers();
  api.groupsList = () => slow.promise;
  const old = refreshGroups();
  api.groupsList = async () => [group("new")];
  await refreshGroups();
  slow.resolve([group("old")]);
  await old;
  assert.deepEqual(get(groups).map((g) => g.group_id_hex), ["new"]);
});

test("a late answer is not shown to the next identity", async () => {
  const slow = Promise.withResolvers();
  api.groupsList = () => slow.promise;
  const old = refreshGroups();
  const slowSync = Promise.withResolvers();
  api.groupsSync = () => slowSync.promise;
  const oldSync = syncGroups();
  clearGroups();
  activeIdentity.set({ username: "bob" });
  slow.resolve([group("alices")]);
  slowSync.resolve([{ group_id_hex: "alices", address: "x", reason: "y" }]);
  await Promise.all([old, oldSync]);
  assert.deepEqual(get(groups), []);
  assert.deepEqual(get(groupFailures), []);
});

test("a list without changes leaves subscribers alone", async () => {
  api.groupsList = async () => [group("a")];
  await refreshGroups();
  let calls = 0;
  const stop = groups.subscribe(() => calls++);
  await refreshGroups();
  assert.equal(calls, 1);
  stop();
});

test("a change is shown at once and then sent as the same identity", async () => {
  const log = [];
  api.groupChange = async (...args) => void log.push(["change", ...args]);
  api.groupsList = async () => [group("a", "left")];
  api.groupsSync = async (identity) => {
    log.push(["sync", identity, get(groups)[0].state]);
    return [{ group_id_hex: "a", address: "kim@c.zone", reason: "down" }];
  };
  await changeGroup("a", { kind: "leave" });
  await settle();
  assert.deepEqual(log, [
    ["change", "alice", "a", { kind: "leave" }],
    ["sync", "alice", "left"],
  ]);
  assert.equal(get(groupFailures)[0].address, "kim@c.zone");
});

test("a change that ends after a switch does nothing to the next identity", async () => {
  const slow = Promise.withResolvers();
  api.groupCreate = () => slow.promise;
  api.groupChange = () => slow.promise;
  const calls = [];
  api.groupsList = async (who) => (calls.push(who), []);
  api.groupsSync = async (who) => (calls.push(who), []);
  const made = createGroup("x", []);
  const left = changeGroup("a", { kind: "leave" });
  clearGroups();
  activeIdentity.set({ username: "bob" });
  slow.resolve(group("alices"));
  assert.equal(await made, null);
  assert.equal(await left, false);
  await settle();
  assert.deepEqual(calls, []);
});

test("a change counts as made when only showing it fails", async () => {
  let syncs = 0;
  api.groupsSync = async () => (syncs++, []);
  api.groupsList = async () => { throw new Error("broken"); };
  api.groupCreate = async () => group("a");
  assert.equal(await createGroup("x", []), "a");
  assert.equal(syncs, 1);
});

test("a refused change is reported and nothing is sent", async () => {
  let syncs = 0;
  api.groupsSync = async () => (syncs++, []);
  api.groupChange = async () => { throw { kind: "group", message: "no" }; };
  await assert.rejects(changeGroup("a", { kind: "leave" }), { message: "no" });
  api.groupCreate = async () => { throw { kind: "group", message: "no" }; };
  await assert.rejects(createGroup("x", []), { message: "no" });
  assert.equal(syncs, 0);
});

test("invites count as requests", () => {
  intros.set([{ intro_id: 1 }]);
  groups.set([group("a", "invited"), group("b"), group("c", "closed")]);
  assert.deepEqual(get(groupInvites).map((g) => g.group_id_hex), ["a"]);
  assert.equal(get(requestCount), 2);
});

test("a mail check brings new groups, and still brings mail when that fails", async () => {
  let n = 0;
  api.receiveMessages = async () => ({ messages: [{ msg_id_hex: `m${++n}` }], save_error: null });
  api.groupsList = async () => [group("fresh")];
  await pollInbox();
  await settle();
  assert.equal(get(groups)[0].group_id_hex, "fresh");
  let failed = 0;
  api.groupsList = async () => { failed++; throw new Error("broken"); };
  await pollInbox();
  await settle();
  assert.equal(failed, 1);
  assert.equal(get(groups)[0].group_id_hex, "fresh");
  assert.deepEqual(get(inbox).map((r) => r.msg_id_hex), ["m2", "m1"]);
});

test("a message sent again replaces its older version, for its identity only", async () => {
  const row = (not_sent_to) => ({
    msg_id_hex: "m",
    group: { group_id_hex: "a", not_sent_to },
  });
  api.sentLoad = async () => [row(["kim"]), { msg_id_hex: "other" }];
  await hydrateSent("alice");
  showSent("alice", row([]));
  assert.equal(get(sent).length, 2);
  assert.deepEqual(get(sent).find((r) => r.msg_id_hex === "m").group.not_sent_to, []);
  showSent("bob", { msg_id_hex: "bobs" });
  assert.equal(get(sent).length, 2);
  clearSent();
  showSent("alice", row([]));
  assert.deepEqual(get(sent), []);
});

test("the member list says what is going on with someone", () => {
  const DAY = 86_400;
  const kim = {
    is_me: false, is_owner: false, joined: null, added_at: 1000,
    has_left: false, key_conflict: false, blocked: false,
  };
  const notes = (over, now = 1000, unreachable = false) =>
    memberNotes({ ...kim, ...over }, now, unreachable).join("; ");
  assert.equal(notes({}), "");
  assert.equal(notes({ joined: true }, 1000 + DAY), "");
  assert.equal(notes({ is_me: true, is_owner: true }), "you; made this group");
  assert.equal(notes({ joined: false }, 1000 + DAY - 1), "not joined yet");
  assert.match(notes({ joined: false }, 1000 + DAY), /^No answer\. Ask them to add you/);
  assert.match(notes({ joined: false }, 1000, true), /^Could not reach them/);
  assert.equal(notes({ blocked: true, has_left: true, joined: false }), "blocked by you; left");
  assert.match(notes({ key_conflict: true, joined: false }, 1000, true), /^Your contact .* other keys/);
});
