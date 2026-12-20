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
const { identityWarnings, PREKEY_WARNING_SECONDS, KEY_WARNING_SECONDS } = await server.ssrLoadModule(
  "/src/lib/identityHealth.ts",
);
const {
  activeIdentity,
  publishedStatus,
  identityHealth,
  republishError,
  keyRejected,
  noteRepublish,
  notePublishOutcome,
  refreshPublishedStatus,
  refreshActiveIdentity,
} = await server.ssrLoadModule("/src/lib/stores/identity.ts");

const NOW = 1_800_000_000;
const HOUR = 3600;
const TTL = 86_400;

const published = (ageSeconds = HOUR) => ({ status: "published", published_at: NOW - ageSeconds });
const prekeys = (...expiries) => ({ status: "checked", expiries });
const health = (record, pk = prekeys(NOW + 20 * HOUR)) => ({
  record,
  prekeys: pk,
  record_ttl_seconds: TTL,
});
const warn = (h, extra = {}) =>
  identityWarnings({ health: h, publishConfigured: true, republishError: null, now: NOW, ...extra });

test("a healthy, current identity shows no warning, and the same identity unpublished does", () => {
  assert.deepEqual(warn(health(published())), []);
  assert.deepEqual(
    warn(health({ status: "not_published" })).map((w) => w.action),
    ["publish"],
  );
});

test("nothing is said before the first check; the first result then warns", () => {
  assert.deepEqual(warn(null), []);
  assert.deepEqual(warn(health(published(), prekeys())).map((w) => w.action), ["refresh_prekeys"]);
});

test("an unpublished identity states the consequence and names the Publish button", () => {
  const [w, ...rest] = warn(health({ status: "not_published" }));
  assert.equal(w.tone, "alarm");
  assert.match(w.text, /^Nobody can message you yet/);
  assert.match(w.text, /Press Publish identity\.$/);
  assert.equal(w.action, "publish");
  assert.equal(w.button, "Publish identity");
  assert.deepEqual(rest, []);
});

test("an identity nobody could confirm absent is hedged and offers both ways forward", () => {
  const reason = "nothing in this zone answered";
  const ws = warn(health({ status: "not_found" }, { status: "unknown", reason }));
  assert.equal(ws.length, 1);
  assert.equal(ws[0].tone, "warn");
  assert.match(ws[0].text, /^We could not find your identity in DNS\./);
  assert.match(ws[0].text, /If you have not published it yet, press Publish identity\./);
  assert.match(ws[0].text, /If you have, your node or network may be down; press Check again later\.$/);
  assert.deepEqual(ws[0].secondary, { action: "recheck", button: "Check again" });
  assert.doesNotMatch(ws[0].text, /Nobody can message you/);
  assert.equal(ws[0].action, "publish");
  assert.equal(ws[0].button, "Publish identity");
  // The definite case keeps the definite wording.
  assert.match(warn(health({ status: "not_published" }))[0].text, /^Nobody can message you yet/);
});

test("a hedged not-found without a publishing destination points at Settings", () => {
  const ws = warn(health({ status: "not_found" }, { status: "unknown", reason: "x" }), {
    publishConfigured: false,
  });
  assert.equal(ws.length, 1);
  assert.equal(ws[0].action, "settings");
  assert.match(ws[0].text, /^We could not find your identity in DNS\./);
});

test("a not-found record shows as unknown in the DNS record row, not as absent", async () => {
  api.identityHealth = async () => health({ status: "not_found" });
  await refreshPublishedStatus();
  assert.equal(get(publishedStatus).status, "unknown");
});

test("without a publishing destination the warning sends the user to Settings", () => {
  const ws = warn(health({ status: "not_published" }, prekeys()), { publishConfigured: false });
  assert.equal(ws.length, 1);
  assert.equal(ws[0].action, "settings");
  assert.match(ws[0].text, /press Open Settings to add a publishing destination\.$/);
});

test("a lookup that could not run says it could not check, never that all is fine or broken", () => {
  const reason = "no DNS resolver answered";
  const ws = warn(health({ status: "unknown", reason }, { status: "unknown", reason }));
  assert.equal(ws.length, 1);
  assert.equal(ws[0].tone, "unknown");
  assert.match(ws[0].text, /^Could not check/);
  assert.match(ws[0].text, /no DNS resolver answered/);
  assert.match(ws[0].text, /press Check again\.$/);
  assert.doesNotMatch(ws[0].text, /Nobody|expired|lose/);
  assert.equal(ws[0].action, "recheck");
});

test("prekeys that could not be checked say so on their own", () => {
  const ws = warn(health(published(), { status: "unknown", reason: "timeout" }));
  assert.equal(ws.length, 1);
  assert.equal(ws[0].tone, "unknown");
  assert.match(ws[0].text, /^Could not check your prekeys \(timeout\)/);
  assert.equal(ws[0].action, "recheck");
});

test("an identity record past its lifetime says how long ago and names Re-publish", () => {
  const [w] = warn(health(published(TTL + 5 * HOUR)));
  assert.equal(w.tone, "alarm");
  assert.match(w.text, /expired 5 hours ago/);
  assert.match(w.text, /Press Re-publish\.$/);
  assert.equal(w.action, "publish");
  assert.equal(w.button, "Re-publish");
});

test("an identity record warns from the second its lifetime ends, not a second before", () => {
  assert.deepEqual(warn(health(published(TTL - 1))), []);
  const [w, ...rest] = warn(health(published(TTL)));
  assert.equal(w.action, "publish");
  assert.match(w.text, /expired under an hour ago/);
  assert.deepEqual(rest, []);
});

test("a failed background republish is reported with its reason and the retry button", () => {
  const ws = warn(health(published()), { republishError: "TSIG rejected" });
  assert.equal(ws.length, 1);
  assert.match(ws[0].text, /could not refresh your identity record \(TSIG rejected\)/);
  assert.match(ws[0].text, /Press Re-publish to try again\.$/);
});

test("no prekeys at all warns with the refresh button", () => {
  const [w, ...rest] = warn(health(published(), prekeys()));
  assert.equal(w.tone, "warn");
  assert.match(w.text, /no prekeys in DNS/);
  assert.match(w.text, /Press Refresh prekeys\.$/);
  assert.equal(w.action, "refresh_prekeys");
  assert.deepEqual(rest, []);
});

test("prekeys that have all expired say how long ago", () => {
  const [w] = warn(health(published(), prekeys(NOW - 3 * HOUR, NOW - 30 * HOUR)));
  assert.match(w.text, /^Your prekeys expired 3 hours ago/);
  assert.equal(w.action, "refresh_prekeys");
});

test("prekeys running out inside the threshold warn; one second outside does not", () => {
  const inside = warn(health(published(), prekeys(NOW - HOUR, NOW + PREKEY_WARNING_SECONDS)));
  assert.equal(inside.length, 1);
  assert.match(inside[0].text, /^Your prekeys run out in 6 hours/);
  const outside = warn(health(published(), prekeys(NOW + 10, NOW + PREKEY_WARNING_SECONDS + 1)));
  assert.deepEqual(outside, []);
  // The same pool an hour later is inside the threshold.
  const later = warn(health(published(), prekeys(NOW + 10, NOW + PREKEY_WARNING_SECONDS + 1)), {
    now: NOW + HOUR,
  });
  assert.deepEqual(later.map((w) => w.action), ["refresh_prekeys"]);
  assert.match(later[0].text, /run out in 5 hours/);
});

test("a prekey expiring this very second still counts as live", () => {
  const [w] = warn(health(published(), prekeys(NOW)));
  assert.match(w.text, /run out in under an hour/);
});

test("every warning sentence names a button to press", () => {
  const cases = [
    health({ status: "not_published" }, prekeys()),
    health({ status: "not_found" }, { status: "unknown", reason: "x" }),
    health({ status: "unknown", reason: "x" }, { status: "unknown", reason: "x" }),
    health(published(), { status: "unknown", reason: "x" }),
    health(published(TTL + HOUR), prekeys(NOW - HOUR)),
    health(published(), prekeys(NOW + HOUR)),
  ];
  for (const h of cases) {
    for (const configured of [true, false]) {
      for (const w of warn(h, { publishConfigured: configured, republishError: "boom" })) {
        assert.ok(w.text.includes(`ress ${w.button}`), w.text);
        if (w.secondary) assert.ok(w.text.includes(`ress ${w.secondary.button}`), w.text);
      }
    }
  }
});

beforeEach(() => {
  activeIdentity.set({ username: "alice" });
  publishedStatus.set(null);
  identityHealth.set(null);
  republishError.set(null);
  keyRejected.set(false);
});

test("refreshing stores the health and derives the DNS-record status from it", async () => {
  api.identityHealth = async () => health(published());
  await refreshPublishedStatus();
  assert.deepEqual(get(publishedStatus), { status: "published" });
  assert.equal(get(identityHealth).record.status, "published");
});

test("a failed health call reads as could-not-check, not as healthy", async () => {
  api.identityHealth = async () => {
    throw { kind: "internal", message: "boom" };
  };
  await refreshPublishedStatus();
  assert.deepEqual(get(publishedStatus), { status: "unknown", reason: "boom" });
  const ws = warn(get(identityHealth));
  assert.equal(ws.length, 1);
  assert.equal(ws[0].tone, "unknown");
});

test("a result that lands after a switch to another identity is dropped", async () => {
  const slow = Promise.withResolvers();
  api.identityHealth = () => slow.promise;
  const pending = refreshPublishedStatus();
  activeIdentity.set({ username: "bob" });
  slow.resolve(health({ status: "not_published" }));
  await pending;
  assert.equal(get(identityHealth), null);
  assert.equal(get(publishedStatus), null);
});

test("the background republish result sets and clears the failure", () => {
  noteRepublish({ action: "failed", reason: "timeout" }, "alice");
  assert.equal(get(republishError), "timeout");
  noteRepublish({ action: "republished" }, "alice");
  assert.equal(get(republishError), null);
});

test("a republish result for an identity that is no longer active is dropped", () => {
  activeIdentity.set({ username: "bob" });
  noteRepublish({ action: "failed", reason: "alice's TSIG" }, "alice");
  assert.equal(get(republishError), null);
});

test("switching identity clears the previous identity's health and republish error", async () => {
  api.identityHealth = async () => health({ status: "not_published" });
  await refreshPublishedStatus();
  noteRepublish({ action: "failed", reason: "timeout" }, "alice");
  assert.equal(get(identityHealth).record.status, "not_published");

  const bobCheck = Promise.withResolvers();
  api.identityHealth = () => bobCheck.promise;
  api.getIdentityInfo = async () => ({ username: "bob", publish_configured: false });
  await refreshActiveIdentity();
  assert.equal(get(activeIdentity).username, "bob");
  assert.equal(get(identityHealth), null);
  assert.equal(get(publishedStatus), null);
  assert.equal(get(republishError), null);

  bobCheck.resolve(health(published()));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(get(identityHealth).record.status, "published");
});

test("re-reading the same identity keeps its republish error", async () => {
  noteRepublish({ action: "failed", reason: "timeout" }, "alice");
  api.identityHealth = async () => health(published());
  api.getIdentityInfo = async () => ({ username: "alice", publish_configured: true });
  await refreshActiveIdentity();
  assert.equal(get(republishError), "timeout");
});

// --- Publishing (TSIG) key -------------------------------------------------

const DAY = 24 * HOUR;

test("a key far from expiry says nothing; one inside the window warns with Renew key", () => {
  assert.deepEqual(warn(health(published()), { keyExpiresAt: NOW + KEY_WARNING_SECONDS + HOUR }), []);
  const [w, ...rest] = warn(health(published()), { keyExpiresAt: NOW + 3 * DAY });
  assert.deepEqual(rest, []);
  assert.equal(w.tone, "warn");
  assert.equal(w.text, "Your publishing key expires in 3 days. Press Renew key to keep publishing.");
  assert.equal(w.action, "renew_key");
  assert.equal(w.button, "Renew key");
});

test("an expired key is an alarm that names Renew key, and comes first", () => {
  const [w, ...rest] = warn(health({ status: "not_published" }), { keyExpiresAt: NOW - 52 * DAY });
  assert.equal(w.tone, "alarm");
  assert.match(w.text, /^Your publishing key expired 52 days ago, so the app cannot publish/);
  assert.match(w.text, /Press Renew key\.$/);
  assert.equal(w.action, "renew_key");
  // The record warning still says what is wrong with the record.
  assert.deepEqual(rest.map((x) => x.action), ["publish"]);
});

test("a key the node refused warns even when its expiry was never recorded", () => {
  assert.deepEqual(warn(health(published()), { keyExpiresAt: null }), []);
  const [w] = warn(health(published()), { keyExpiresAt: null, keyRejected: true });
  assert.equal(w.tone, "alarm");
  assert.match(w.text, /^Your node no longer accepts your publishing key/);
  assert.equal(w.action, "renew_key");
});

test("a refused key replaces the republish failure it caused instead of adding to it", () => {
  const reason = "node rejected the DNS UPDATE";
  assert.deepEqual(
    warn(health(published()), { republishError: reason }).map((w) => w.button),
    ["Re-publish"],
  );
  assert.deepEqual(
    warn(health(published()), { republishError: reason, keyRejected: true }).map((w) => w.button),
    ["Renew key"],
  );
  // A key that is only close to expiry still works, so the failure stays.
  assert.deepEqual(
    warn(health(published()), { republishError: reason, keyExpiresAt: NOW + DAY }).map((w) => w.button),
    ["Renew key", "Re-publish"],
  );
});

test("without a publishing destination there is no key to renew", () => {
  const warnings = warn(health({ status: "not_published" }), {
    publishConfigured: false,
    keyExpiresAt: NOW - DAY,
    keyRejected: true,
  });
  assert.deepEqual(warnings.map((w) => w.action), ["settings"]);
});

test("a background republish refused for the key marks the key; a success clears it", () => {
  noteRepublish({ action: "failed", reason: "timeout", kind: "io" }, "alice");
  assert.equal(get(keyRejected), false);
  noteRepublish({ action: "failed", reason: "refused", kind: "tsig_rejected" }, "alice");
  assert.equal(get(keyRejected), true);
  noteRepublish({ action: "republished" }, "alice");
  assert.equal(get(keyRejected), false);
});

test("a foreground publish marks the key only when the node refused the key", () => {
  notePublishOutcome({ kind: "net", message: "no answer" });
  assert.equal(get(keyRejected), false);
  notePublishOutcome({ kind: "tsig_rejected", message: "refused" });
  assert.equal(get(keyRejected), true);
  // An unrelated failure afterwards says nothing new about the key.
  notePublishOutcome({ kind: "net", message: "no answer" });
  assert.equal(get(keyRejected), true);
  notePublishOutcome(null);
  assert.equal(get(keyRejected), false);
});

test("switching identity forgets that the previous identity's key was refused", async () => {
  keyRejected.set(true);
  api.identityHealth = async () => health(published());
  api.getIdentityInfo = async () => ({ username: "bob", publish_configured: true });
  await refreshActiveIdentity();
  assert.equal(get(keyRejected), false);
});
