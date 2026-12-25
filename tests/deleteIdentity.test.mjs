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
const { inbox } = await server.ssrLoadModule("/src/lib/stores/inbox.ts");
const { contacts } = await server.ssrLoadModule("/src/lib/stores/contacts.ts");
const { deleteIdentity, nameConfirmed } = await server.ssrLoadModule("/src/lib/deleteIdentity.ts");

let calls;
beforeEach(() => {
  calls = [];
  api.unpublishActiveIdentity = async (username) => {
    calls.push(`unpublish ${username}`);
    return { removed: ["id-x.mesh.example"], left: [] };
  };
  api.deleteIdentity = async (username) => {
    calls.push(`delete ${username}`);
  };
  api.getIdentityInfo = async () => null;
  api.identityHealth = async () => ({
    record: { status: "found" },
    prekeys: { status: "found" },
    record_ttl_seconds: 0,
  });
  api.handoverStatus = async () => ({ in_use_here: true });
  activeIdentity.set({ username: "alice", name: "alice", domain: "mesh.example" });
  inbox.set([{ msg_id: "m1" }]);
  contacts.set([{ username: "bob" }]);
});

test("removing from DNS comes first, then the files go", async () => {
  const out = await deleteIdentity({ username: "alice", wasActive: true, removeFromDns: true });
  assert.deepEqual(out, { kind: "deleted" });
  assert.deepEqual(calls, ["unpublish alice", "delete alice"]);
});

test("without the DNS step, DNS is not touched", async () => {
  const out = await deleteIdentity({ username: "alice", wasActive: true, removeFromDns: false });
  assert.deepEqual(out, { kind: "deleted" });
  assert.deepEqual(calls, ["delete alice"]);
});

test("a DNS step that fails keeps the files, and says why", async () => {
  api.unpublishActiveIdentity = async () => {
    calls.push("unpublish alice");
    throw { kind: "network", message: "node did not answer" };
  };
  const out = await deleteIdentity({ username: "alice", wasActive: true, removeFromDns: true });
  assert.deepEqual(out, { kind: "dns_failed", message: "node did not answer" });
  assert.deepEqual(calls, ["unpublish alice"]);
  assert.equal(get(inbox).length, 1, "nothing cleared yet");
});

test("records left behind in DNS keep the files, and name what is left", async () => {
  api.unpublishActiveIdentity = async () => {
    calls.push("unpublish alice");
    return { removed: ["id-x.mesh.example"], left: ["prekeys.id-x.mesh.example"] };
  };
  const out = await deleteIdentity({ username: "alice", wasActive: true, removeFromDns: true });
  assert.deepEqual(out, { kind: "dns_partial", left: ["prekeys.id-x.mesh.example"] });
  assert.deepEqual(calls, ["unpublish alice"]);
});

test("a local delete that fails says why", async () => {
  api.deleteIdentity = async () => {
    throw { kind: "io", message: "removing /x: permission denied" };
  };
  api.getIdentityInfo = async () => ({ username: "alice", name: "alice", domain: "mesh.example" });
  const out = await deleteIdentity({ username: "alice", wasActive: true, removeFromDns: false });
  assert.deepEqual(out, { kind: "failed", message: "removing /x: permission denied" });
  assert.equal(get(inbox).length, 1, "still open, so its mail is still shown");
});

test("a local delete that fails after locking it shows it locked", async () => {
  api.deleteIdentity = async () => {
    throw { kind: "io", message: "removing /x: permission denied" };
  };
  const out = await deleteIdentity({ username: "alice", wasActive: true, removeFromDns: false });
  assert.equal(out.kind, "failed");
  assert.equal(get(activeIdentity), null);
  assert.deepEqual(get(inbox), []);
  assert.deepEqual(get(contacts), []);
});

test("deleting the open identity clears what was on screen for it", async () => {
  await deleteIdentity({ username: "alice", wasActive: true, removeFromDns: false });
  assert.deepEqual(get(inbox), []);
  assert.deepEqual(get(contacts), []);
  assert.equal(get(activeIdentity), null);
});

test("deleting another identity leaves the open one alone", async () => {
  api.getIdentityInfo = async () => ({ username: "alice", name: "alice", domain: "mesh.example" });
  const out = await deleteIdentity({ username: "carol", wasActive: false, removeFromDns: false });
  assert.deepEqual(out, { kind: "deleted" });
  assert.deepEqual(calls, ["delete carol"]);
  assert.equal(get(inbox).length, 1);
  assert.equal(get(contacts).length, 1);
  assert.equal(get(activeIdentity)?.username, "alice");
});

test("DNS can only be cleaned for the open identity", async () => {
  const out = await deleteIdentity({ username: "carol", wasActive: false, removeFromDns: true });
  assert.equal(out.kind, "failed");
  assert.deepEqual(calls, []);
});

test("the typed name has to match the identity's name", () => {
  assert.equal(nameConfirmed("alice", "alice"), true);
  assert.equal(nameConfirmed(" alice ", "alice"), true);
  assert.equal(nameConfirmed("alic", "alice"), false);
  assert.equal(nameConfirmed("", "alice"), false);
  assert.equal(nameConfirmed("ALICE", "alice"), false);
});

test("an identity opened elsewhere just before its delete is cleared from the screen", async () => {
  // The page thought it was locked; it was opened before the delete ran.
  const out = await deleteIdentity({ username: "alice", wasActive: false, removeFromDns: false });
  assert.deepEqual(out, { kind: "deleted" });
  assert.equal(get(activeIdentity), null);
  assert.deepEqual(get(inbox), []);
  assert.deepEqual(get(contacts), []);
});
