import assert from "node:assert/strict";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { get } from "svelte/store";

const server = await createServer({
  configFile: false,
  resolve: { alias: { $lib: fileURLToPath(new URL("../src/lib", import.meta.url)) } },
  server: { middlewareMode: true, ws: false, hmr: false, watch: null },
});
after(() => server.close());
const { accountBanner, KEY_WARNING_SECONDS } = await server.ssrLoadModule(
  "/src/lib/accountBanner.ts",
);
const { api } = await server.ssrLoadModule("/src/lib/api.ts");
const { activeIdentity, keyExpiresAt, refreshHandover, clearIdentityHealth } =
  await server.ssrLoadModule("/src/lib/stores/identity.ts");

const NOW = 1_800_000_000;
const DAY = 86_400;

test("nothing to say while in use with a key far from expiry, or an unknown expiry", () => {
  assert.equal(accountBanner({ inUseHere: true, keyExpiresAt: null, now: NOW }), null);
  assert.equal(
    accountBanner({ inUseHere: true, keyExpiresAt: NOW + KEY_WARNING_SECONDS + 1, now: NOW }),
    null,
  );
});

test("a key that runs out within two weeks warns, and the sentence names the button", () => {
  const b = accountBanner({ inUseHere: true, keyExpiresAt: NOW + 3 * DAY, now: NOW });
  assert.equal(b.tone, "warn");
  assert.equal(b.button, "Renew key");
  assert.match(b.title, /runs out in 3 days/);
  assert.match(b.text, /Only this computer keeps publishing/);
  assert.ok(b.text.includes(`press ${b.button}`), b.text);
  assert.equal(KEY_WARNING_SECONDS, 14 * DAY);
});

test("an expired key is an alarm whether or not the gate has closed yet", () => {
  for (const inUseHere of [true, false]) {
    const b = accountBanner({ inUseHere, keyExpiresAt: NOW - 2 * DAY, now: NOW });
    assert.equal(b.tone, "alarm", `inUseHere=${inUseHere}`);
    assert.equal(b.button, "Renew key");
    assert.match(b.title, /has run out/);
    assert.match(b.text, /2 days ago/);
    assert.ok(b.text.includes(`press ${b.button}`), b.text);
    // Renewing makes this computer the one in use and stops any other;
    // the text must not hide that.
    assert.match(b.text, /this computer the one in use, and any other computer stops publishing/);
  }
});

test("another computer in use, with a key that has not run out, keeps the Use it here wording", () => {
  for (const keyExpiresAt of [null, NOW + 30 * DAY, NOW + DAY]) {
    const b = accountBanner({ inUseHere: false, keyExpiresAt, now: NOW });
    assert.equal(b.button, "Use it here", `expiry ${keyExpiresAt}`);
    assert.match(b.title, /in use on another computer/);
  }
});

test("the handover check also brings the key's expiry, and clearing forgets it", async () => {
  activeIdentity.set({ username: "alice", name: "alice", domain: "mesh.example" });
  api.handoverStatus = async () => ({ in_use_here: true, key_expires_at: NOW + DAY });
  await refreshHandover();
  assert.equal(get(keyExpiresAt), NOW + DAY);
  clearIdentityHealth();
  assert.equal(get(keyExpiresAt), null);
});

test("a handover answer for an identity that is no longer open is dropped", async () => {
  activeIdentity.set({ username: "alice", name: "alice", domain: "mesh.example" });
  keyExpiresAt.set(NOW);
  let asked = 0;
  api.handoverStatus = async () => {
    asked += 1;
    // Bob is opened, with his own expiry, while Alice's answer is in flight.
    activeIdentity.set({ username: "bob", name: "bob", domain: "mesh.example" });
    keyExpiresAt.set(NOW + 9 * DAY);
    return { in_use_here: true, key_expires_at: NOW + DAY };
  };
  await refreshHandover();
  assert.equal(asked, 1);
  assert.equal(get(activeIdentity).username, "bob");
  assert.equal(get(keyExpiresAt), NOW + 9 * DAY, "alice's answer must not replace bob's");
});

test("an older handover answer that arrives after a newer one is dropped", async () => {
  activeIdentity.set({ username: "alice", name: "alice", domain: "mesh.example" });
  let releaseOld;
  const oldAnswer = new Promise((r) => (releaseOld = r));
  let calls = 0;
  api.handoverStatus = async () => {
    calls += 1;
    if (calls === 1) {
      await oldAnswer;
      return { in_use_here: false, key_expires_at: NOW - DAY };
    }
    return { in_use_here: true, key_expires_at: NOW + 80 * DAY };
  };
  const first = refreshHandover();
  await refreshHandover();
  releaseOld();
  await first;
  assert.equal(calls, 2);
  assert.equal(get(keyExpiresAt), NOW + 80 * DAY, "the renewed key's expiry stays");
});
