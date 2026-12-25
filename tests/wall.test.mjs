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
  charCount, canPost, clearWall, wallLoaded, wallEmpty, wallDraft, wallConfirming, wallUnchecked,
  wallShowsOnHome, isContact, withMention, contactFor, refreshWall,
} = await server.ssrLoadModule("/src/lib/stores/wall.ts");
const { contacts } = await server.ssrLoadModule("/src/lib/stores/contacts.ts");

const policy = (o = {}) => ({
  available: true, posting: "open", allowed: true, max_chars: 280, daily_limit: 10, remaining: 5, ...o,
});
const feed = (posts, unchecked = 0) => ({ posts, unchecked });
const post = (id, o = {}) => ({ id, author: "alice@a.test", origin: "a.test", ts: 1, text: id, mine: true, ...o });

const settle = () => new Promise((resolve) => setImmediate(resolve));
// Fails instead of hanging when `p` does not settle soon.
function within(p, ms = 1000) {
  return Promise.race([
    p,
    new Promise((_, reject) => setTimeout(() => reject(new Error("still waiting")), ms).unref()),
  ]);
}

// A mocked call that says when it was made and answers when told to.
function held() {
  const started = Promise.withResolvers();
  const answer = Promise.withResolvers();
  return {
    started: started.promise,
    answer,
    fn: () => {
      started.resolve();
      return answer.promise;
    },
  };
}

beforeEach(() => {
  clearWall();
  activeIdentity.set({ username: "alice" });
  api.wallPolicy = async () => policy();
  api.wallFeed = async () => feed([]);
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
  api.wallFeed = async () => feed([post("a")]);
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
  const slow = held();
  api.wallFeed = slow.fn;
  const old = loadWall();
  await slow.started;
  clearWall();
  activeIdentity.set({ username: "bob" });
  api.wallFeed = async () => feed([post("bob-post")]);
  await loadWall();
  slow.answer.resolve(feed([post("alice-post")]));
  await old;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["bob-post"]);
});

test("loadWall failure clears the policy and keeps the feed", async () => {
  api.wallFeed = async () => feed([post("a")]);
  await loadWall();
  api.wallPolicy = async () => { throw { kind: "wall_unreachable", message: "no node" }; };
  await loadWall();
  assert.equal(get(wallPolicy), null);
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["a"]);
  assert.equal(get(wallError), "no node");
});

test("two loads on one identity: the older answer is dropped", async () => {
  const slow = held();
  api.wallFeed = slow.fn;
  const old = loadWall();
  await slow.started;
  api.wallFeed = async () => feed([post("new")]);
  await loadWall();
  slow.answer.resolve(feed([post("old")]));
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
  api.wallFeed = async () => feed([post("a")]);
  const pending = loadWall();
  clearWall();
  await pending;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["a"]);
  assert.equal(get(wallPolicy).available, true);
});

test("the empty-wall state needs a successful load of an available wall", async () => {
  assert.equal(get(wallEmpty), false, "before any load");
  api.wallFeed = async () => { throw { kind: "wall_unreachable", message: "no node" }; };
  await loadWall();
  assert.equal(get(wallEmpty), false, "after a failure");
  api.wallPolicy = async () => policy({ available: false });
  api.wallFeed = async () => feed([]);
  await loadWall();
  assert.equal(get(wallEmpty), false, "on a node without walls");
  api.wallPolicy = async () => policy();
  await loadWall();
  assert.equal(get(wallEmpty), true, "loaded and empty");
  api.wallFeed = async () => { throw { kind: "wall_unchecked", message: "unchecked" }; };
  await loadWall();
  assert.equal(get(wallEmpty), false, "a later failure");
});

test("a feed that says the node has no wall shows the wall as unavailable", async () => {
  api.wallFeed = async () => { throw { kind: "wall_unavailable", message: "no wall" }; };
  await loadWall();
  assert.equal(get(wallPolicy).available, false);
  assert.equal(get(wallError), null);
  assert.equal(get(wallLoaded), false);
  assert.equal(canPost(get(wallPolicy), "hi"), false);
});

test("a switch or lock drops the draft and the pending delete", () => {
  wallDraft.set("alice's words");
  wallConfirming.set("a");
  clearWall();
  assert.equal(get(wallDraft), "");
  assert.equal(get(wallConfirming), "");
});

test("deleting removes only our own post with that id", async () => {
  wallFeed.set([post("a"), post("a", { author: "bob@b.test", mine: false }), post("b")]);
  api.wallDelete = async () => {};
  await deleteFromWall("a");
  assert.deepEqual(
    get(wallFeed).map((p) => `${p.author}/${p.id}`),
    ["bob@b.test/a", "alice@a.test/b"],
  );
});

test("a load that started before a post cannot undo it", async () => {
  const slow = held();
  api.wallFeed = slow.fn;
  const pending = loadWall();
  await slow.started;
  api.wallPost = async () => post("new");
  assert.equal(await postToWall("hi"), true);
  slow.answer.resolve(feed([post("old")]));
  await pending;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["new"]);
});

test("a load that started before a delete cannot bring the post back", async () => {
  wallFeed.set([post("a"), post("b")]);
  const slow = held();
  api.wallFeed = slow.fn;
  const pending = loadWall();
  await slow.started;
  api.wallDelete = async () => {};
  await deleteFromWall("a");
  slow.answer.resolve(feed([post("a"), post("b")]));
  await pending;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["b"]);
});

test("a post uses up one of the posts left today", async () => {
  api.wallPolicy = async () => policy({ remaining: 1 });
  await loadWall();
  api.wallPost = async () => post("new");
  assert.equal(await postToWall("hi"), true);
  assert.equal(get(wallPolicy).remaining, 0);
  assert.equal(canPost(get(wallPolicy), "again"), false);
  api.wallPolicy = async () => policy({ remaining: null });
  await loadWall();
  await postToWall("hi");
  assert.equal(get(wallPolicy).remaining, null);
});

test("a late answer after a clear and lock, with no new load, leaves the wall cleared", async () => {
  for (const settle of ["resolve", "reject"]) {
    const slow = held();
    api.wallFeed = slow.fn;
    const pending = loadWall();
    await slow.started;
    clearWall();
    activeIdentity.set(null);
    if (settle === "resolve") slow.answer.resolve(feed([post("alice-post")]));
    else slow.answer.reject({ kind: "wall_unreachable", message: "late failure" });
    await pending;
    assert.deepEqual(get(wallFeed), [], settle);
    assert.equal(get(wallPolicy), null, settle);
    assert.equal(get(wallError), null, settle);
    assert.equal(get(wallLoaded), false, settle);
    activeIdentity.set({ username: "alice" });
  }
});

test("deleting the last shown post is not an empty wall while some were left out", async () => {
  api.wallFeed = async () => feed([post("a")], 1);
  await loadWall();
  assert.equal(get(wallUnchecked), 1);
  api.wallDelete = async () => {};
  await deleteFromWall("a");
  assert.deepEqual(get(wallFeed), []);
  assert.equal(get(wallEmpty), false);
});

test("a post a refresh already brought in is not added twice or counted twice", async () => {
  const slow = held();
  api.wallPost = slow.fn;
  const pending = postToWall("hi");
  await slow.started;
  // the node already has it, and its policy already counted it
  api.wallPolicy = async () => policy({ remaining: 4 });
  api.wallFeed = async () => feed([post("new")]);
  await loadWall();
  slow.answer.resolve(post("new"));
  assert.equal(await pending, true);
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["new"]);
  assert.equal(get(wallPolicy).remaining, 4);
});

test("a late post clears the draft only if it is still the text that was sent", async () => {
  const slow = held();
  api.wallPost = slow.fn;
  wallDraft.set("first");
  const pending = postToWall("first");
  await slow.started;
  wallDraft.set("a newer draft");
  slow.answer.resolve(post("first"));
  assert.equal(await pending, true);
  assert.equal(get(wallDraft), "a newer draft");
  api.wallPost = async () => post("second");
  wallDraft.set("second");
  assert.equal(await postToWall("second"), true);
  assert.equal(get(wallDraft), "");
});

test("wallShowsOnHome is true only while the last load found a wall", async () => {
  assert.equal(get(wallShowsOnHome), false, "nothing loaded yet");
  await loadWall();
  assert.equal(get(wallShowsOnHome), true, "an available wall, even an empty one");

  clearWall();
  assert.equal(get(wallShowsOnHome), false, "clearWall, which a lock or switch calls, hides it");

  // Each failure follows a load that showed the wall, so the wall has to go.
  await loadWall();
  assert.equal(get(wallShowsOnHome), true);
  api.wallFeed = async () => { throw { kind: "wall_unreachable", message: "down" }; };
  await loadWall();
  assert.equal(get(wallShowsOnHome), false, "a node that stopped answering");

  api.wallFeed = async () => feed([]);
  await loadWall();
  assert.equal(get(wallShowsOnHome), true);
  api.wallFeed = async () => { throw { kind: "wall_unavailable", message: "no wall" }; };
  await loadWall();
  assert.equal(get(wallShowsOnHome), false, "a node that turned its wall off");
});

const contact = (username, domain) => ({
  username, domain, x25519_public_key_hex: "", ed25519_signing_public_key_hex: "",
});

test("isContact matches the whole address, any case", () => {
  const list = [contact("bob", "b.test")];
  assert.equal(isContact(list, "bob@b.test"), true);
  assert.equal(isContact(list, "BOB@B.test"), true);
  assert.equal(isContact(list, "bob@c.test"), false);
  assert.equal(isContact([], "bob@b.test"), false);
});

test("withMention puts the author in front once", () => {
  assert.equal(withMention("", "Bob@b.test"), "@bob@b.test ");
  assert.equal(withMention("  hi", "bob@b.test"), "@bob@b.test hi");
  assert.equal(withMention("@bob@b.test hi", "bob@b.test"), "@bob@b.test hi");
  // Already mentioned further in, or in other case: left alone.
  assert.equal(withMention("@carol@c.test @Bob@b.test hi", "bob@b.test"), "@carol@c.test @Bob@b.test hi");
  // A longer address that only starts the same is not a mention of bob.
  assert.equal(withMention("@bob@b.test.evil hi", "bob@b.test"), "@bob@b.test @bob@b.test.evil hi");
  // Punctuation after a mention still counts as the mention.
  assert.equal(withMention("Thanks @bob@b.test!", "bob@b.test"), "Thanks @bob@b.test!");
});

test("contactFor opens a contact without adding it again", async () => {
  contacts.set([contact("bob", "b.test")]);
  let added = 0;
  api.fetchAndAddContact = async () => { added += 1; };
  assert.equal(await contactFor("Bob@b.test"), "bob@b.test");
  assert.equal(added, 0);
});

test("contactFor adds a stranger from DNS, then opens them", async () => {
  contacts.set([]);
  const asked = [];
  api.fetchAndAddContact = async (a) => { asked.push(a); };
  api.listContacts = async () => [contact("carol", "c.test")];
  assert.equal(await contactFor("Carol@c.test"), "carol@c.test");
  assert.deepEqual(asked, ["carol@c.test"]);
  assert.equal(isContact(get(contacts), "carol@c.test"), true);
});

test("contactFor throws when the stranger cannot be added", async () => {
  contacts.set([]);
  api.fetchAndAddContact = async () => { throw { kind: "not_found", message: "no identity" }; };
  await assert.rejects(contactFor("dan@d.test"), { kind: "not_found", message: "no identity" });
});

test("contactFor throws when the add did not pin that author", async () => {
  contacts.set([]);
  api.fetchAndAddContact = async () => {};
  api.listContacts = async () => [contact("someone", "else.test")];
  await assert.rejects(contactFor("dan@d.test"), /dan@d.test was not added/);
});

test("contactFor answers null when the wall was cleared meanwhile", async () => {
  contacts.set([]);
  const h = held();
  api.fetchAndAddContact = h.fn;
  api.listContacts = async () => [contact("erin", "e.test")];
  const result = contactFor("erin@e.test");
  await h.started;
  clearWall();
  h.answer.resolve();
  assert.equal(await result, null);
});

test("a refresh brings in a post made elsewhere", async () => {
  api.wallFeed = async () => feed([post("a")]);
  await loadWall();
  api.wallFeed = async () => feed([post("b", { mine: false, author: "bob@b.test" }), post("a")]);
  await refreshWall();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["b", "a"]);
});

test("a refresh with nothing new leaves the feed alone", async () => {
  let asked = 0;
  api.wallFeed = async () => {
    asked++;
    return feed([post("a")]);
  };
  await loadWall();
  let updates = 0;
  const stop = wallFeed.subscribe(() => updates++);
  const policyBefore = get(wallPolicy);
  let policyUpdates = 0;
  const stopPolicy = wallPolicy.subscribe(() => policyUpdates++);
  await refreshWall();
  assert.equal(updates, 1, "subscribe only");
  assert.equal(policyUpdates, 1, "subscribe only");
  assert.equal(get(wallPolicy), policyBefore);
  assert.equal(asked, 2, "the refresh did look");
  stop();
  stopPolicy();
});

test("a refresh that fails keeps the wall on screen and says nothing", async () => {
  api.wallFeed = async () => feed([post("a")]);
  await loadWall();
  api.wallFeed = async () => {
    throw { kind: "network", message: "timed out" };
  };
  await refreshWall();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["a"]);
  assert.equal(get(wallPolicy)?.available, true);
  assert.equal(get(wallError), null);
  assert.equal(get(wallLoaded), true);
  api.wallFeed = async () => feed([post("d"), post("a")]);
  await refreshWall();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["d", "a"], "and the next one works");
});

test("a wall that comes back after the node said it had none is shown again", async () => {
  await loadWall();
  api.wallPolicy = async () => policy({ available: false });
  await refreshWall();
  assert.equal(get(wallPolicy)?.available, false);
  api.wallPolicy = async () => policy();
  api.wallFeed = async () => feed([post("back")]);
  await refreshWall();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["back"]);
});

test("a slow node still gets its posts shown when the next minute comes first", async () => {
  await loadWall();
  const slow = held();
  let asked = 0;
  // The first look answers late; any look after it would never answer.
  api.wallFeed = () => {
    asked++;
    api.wallFeed = () => {
      asked++;
      return new Promise(() => {});
    };
    return slow.fn();
  };
  const first = refreshWall();
  await slow.started;
  const second = refreshWall();
  slow.answer.resolve(feed([post("late")]));
  await within(Promise.all([first, second]));
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["late"]);
  assert.equal(asked, 1, "the second waited for the first");
});

test("a refresh keeps the text being written", async () => {
  await loadWall();
  wallDraft.set("half a thought");
  api.wallFeed = async () => feed([post("c", { mine: false })]);
  await refreshWall();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["c"], "the refresh landed");
  assert.equal(get(wallDraft), "half a thought");
});

test("a refresh that answers after a post does not take the post away", async () => {
  await loadWall();
  const slow = held();
  api.wallFeed = slow.fn;
  const refreshing = refreshWall();
  await slow.started;
  api.wallPost = async () => post("new");
  await postToWall("new");
  slow.answer.resolve(feed([]));
  await refreshing;
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["new"]);
});

test("a refresh before the wall ever loaded does nothing", async () => {
  let asked = 0;
  api.wallFeed = async () => {
    asked++;
    return feed([post("a")]);
  };
  await refreshWall();
  assert.equal(asked, 0);
  assert.deepEqual(get(wallFeed), []);
});

test("after a switch, a refresh does not wait on the last identity's", async () => {
  await loadWall();
  const slow = held();
  api.wallFeed = slow.fn;
  void refreshWall();
  await slow.started;
  clearWall();
  activeIdentity.set({ username: "bob" });
  api.wallFeed = async () => feed([post("bobs", { author: "bob@b.test" })]);
  await loadWall();
  api.wallFeed = async () => feed([post("bobs2", { author: "bob@b.test" }), post("bobs", { author: "bob@b.test" })]);
  await within(refreshWall());
  slow.answer.resolve(feed([post("alices")]));
  await settle();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["bobs2", "bobs"]);
});

test("a refresh that never answers is given up on after two minutes", async () => {
  await loadWall();
  api.wallFeed = () => new Promise(() => {});
  void refreshWall(1_000);
  api.wallFeed = async () => feed([post("fresh")]);
  await within(refreshWall(1_000 + 121_000));
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["fresh"]);
});

test("a wall whose first load failed is loaded again by the refresh", async () => {
  api.wallFeed = async () => {
    throw { kind: "network", message: "timed out" };
  };
  await loadWall();
  assert.equal(get(wallPolicy), null);
  api.wallFeed = async () => feed([post("up")]);
  await refreshWall();
  assert.deepEqual(get(wallFeed).map((p) => p.id), ["up"]);
  assert.equal(get(wallError), null);
});
