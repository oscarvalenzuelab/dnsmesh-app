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
const {
  wallFeed, wallPolicy, wallError, loadWall, postToWall, deleteFromWall,
  charCount, canPost, clearWall,
} = await server.ssrLoadModule("/src/lib/stores/wall.ts");

const policy = (o = {}) => ({
  available: true, posting: "open", allowed: true, max_chars: 280, daily_limit: 10, remaining: 5, ...o,
});
const post = (id, o = {}) => ({ id, author: "alice@a.test", origin: "a.test", ts: 1, text: id, mine: true, ...o });

beforeEach(() => {
  clearWall();
  activeIdentity.set({ username: "alice" });
  api.wallPolicy = async () => policy();
  api.wallFeed = async () => [];
});

test("charCount counts emoji as one", () => {
  assert.equal(charCount("😀".repeat(280)), 280);
});

test("canPost false when not allowed, empty, or over max", () => {
  assert.equal(canPost(policy(), "hi"), true);
  assert.equal(canPost(null, "hi"), false);
  assert.equal(canPost(policy({ allowed: false }), "hi"), false);
  assert.equal(canPost(policy({ allowed: null }), "hi"), false);
  assert.equal(canPost(policy({ available: false }), "hi"), false);
  assert.equal(canPost(policy({ remaining: 0 }), "hi"), false);
  assert.equal(canPost(policy(), "   "), false);
  assert.equal(canPost(policy({ max_chars: 3 }), "abcd"), false);
  assert.equal(canPost(policy({ max_chars: 3 }), "abc"), true);
});

test("canPost counts the raw text, as the node does", () => {
  assert.equal(canPost(policy({ max_chars: 280 }), "a".repeat(280) + "\n"), false);
  assert.equal(canPost(policy({ max_chars: 280 }), "a".repeat(280)), true);
});

test("loadWall fills the feed and policy", async () => {
  api.wallFeed = async () => [post("a")];
  await loadWall();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["a"]);
  assert.equal(get(wallPolicy).max_chars, 280);
  assert.equal(get(wallError), null);
});

test("loadWall sets wallError when the node cannot be reached", async () => {
  api.wallFeed = async () => { throw { kind: "wall_unreachable", message: "no node" }; };
  await loadWall();
  assert.equal(get(wallError), "no node");
});

test("postToWall prepends the new post and returns true", async () => {
  wallFeed.set([post("old")]);
  api.wallPost = async (identity, text) => {
    assert.equal(identity, "alice");
    return post("new", { text });
  };
  assert.equal(await postToWall("hello"), true);
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["new", "old"]);
});

test("postToWall sets wallError from the command message and returns false", async () => {
  api.wallPost = async () => { throw { kind: "wall_refused", message: "The node refused it." }; };
  assert.equal(await postToWall("hello"), false);
  assert.equal(get(wallError), "The node refused it.");
});

test("deleteFromWall removes the post", async () => {
  wallFeed.set([post("a"), post("b")]);
  api.wallDelete = async () => {};
  await deleteFromWall("a");
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["b"]);
});

test("late feed for an old identity is ignored", async () => {
  const slow = Promise.withResolvers();
  api.wallFeed = () => slow.promise;
  const old = loadWall();
  clearWall();
  activeIdentity.set({ username: "bob" });
  api.wallFeed = async () => [post("bob-post")];
  await loadWall();
  slow.resolve([post("alice-post")]);
  await old;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["bob-post"]);
});

test("loadWall failure clears the policy and keeps the feed", async () => {
  api.wallFeed = async () => [post("a")];
  await loadWall();
  api.wallPolicy = async () => { throw { kind: "wall_unreachable", message: "no node" }; };
  await loadWall();
  assert.equal(get(wallPolicy), null);
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["a"]);
  assert.equal(get(wallError), "no node");
});

test("two loads on one identity: the older answer is dropped", async () => {
  const slow = Promise.withResolvers();
  api.wallFeed = () => slow.promise;
  const old = loadWall();
  api.wallFeed = async () => [post("new")];
  await loadWall();
  slow.resolve([post("old")]);
  await old;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["new"]);
});

test("a post that finishes after a switch is dropped", async () => {
  const slow = Promise.withResolvers();
  api.wallPost = () => slow.promise;
  const pending = postToWall("hi");
  clearWall();
  activeIdentity.set({ username: "bob" });
  slow.resolve(post("late"));
  assert.equal(await pending, false);
  assert.deepEqual(get(wallFeed), []);
});

test("a delete that finishes after a switch leaves the new feed alone", async () => {
  const slow = Promise.withResolvers();
  api.wallDelete = () => slow.promise;
  const pending = deleteFromWall("a");
  clearWall();
  wallFeed.set([post("a")]);
  slow.resolve();
  await pending;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["a"]);
});

test("public page never uses raw html", async () => {
  const { readFile } = await import("node:fs/promises");
  const src = await readFile(
    fileURLToPath(new URL("../src/routes/public/+page.svelte", import.meta.url)),
    "utf8",
  );
  assert.ok(!src.includes("{@html"));
});

test("a clear in the same flush as a load does not cancel the load", async () => {
  api.wallFeed = async () => [post("a")];
  const pending = loadWall();
  clearWall();
  await pending;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["a"]);
  assert.equal(get(wallPolicy).available, true);
});
