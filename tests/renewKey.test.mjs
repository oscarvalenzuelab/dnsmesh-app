import assert from "node:assert/strict";
import { after, beforeEach, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";

const server = await createServer({
  configFile: false,
  resolve: { alias: { $lib: fileURLToPath(new URL("../src/lib", import.meta.url)) } },
  server: { middlewareMode: true, ws: false, hmr: false, watch: null },
});
after(() => server.close());
const { api } = await server.ssrLoadModule("/src/lib/api.ts");
const { renewPublishingKey, registrationEndpoint, serverHost, RenewKeyError } =
  await server.ssrLoadModule("/src/lib/renewKey.ts");

const ACTIVE = { username: "fome", domain: "dmp.example.io", publish_configured: true };
const PUBLISH = {
  zone: "dmp.example.io",
  server: "example.io:53",
  tsig_key_name: "fome-old.dmp.example.io.",
  tsig_algorithm: "hmac-sha256",
  tsig_secret_path: "/tmp/tsig.key",
  tsig_expires_at: null,
};
const REGISTERED = {
  key_name: "fome-new.dmp.example.io.",
  algorithm: "hmac-sha256",
  secret_base64: "c2VjcmV0",
  dns_zone: "dmp.example.io",
  dns_server: "example.io",
  expires_at: 1_900_000_000,
};

// Every call the flow makes, in order, with its arguments.
let calls;
function stubApi() {
  calls = [];
  const record =
    (name, result) =>
    async (...args) => {
      calls.push([name, ...args]);
      return typeof result === "function" ? result(...args) : result;
    };
  api.getIdentityConfig = record("getIdentityConfig", {
    username: "fome",
    publish: PUBLISH,
    resolvers: ["9.9.9.9"],
    claim_via: ["dmp.example.de"],
  });
  api.registerTsig = record("registerTsig", REGISTERED);
  api.updatePublishConfig = record("updatePublishConfig", {});
  api.initOrUnlock = record("initOrUnlock", { ...ACTIVE, tsig_expires_at: REGISTERED.expires_at });
  api.publishIdentity = record("publishIdentity", undefined);
}
beforeEach(stubApi);

const failWith = (name, err) => {
  api[name] = async (...args) => {
    calls.push([name, ...args]);
    throw err;
  };
};

test("renewing registers with the current node, saves the new key, unlocks, and publishes", async () => {
  const result = await renewPublishingKey(ACTIVE, "pass phrase");
  assert.deepEqual(
    calls.map(([name]) => name),
    ["getIdentityConfig", "registerTsig", "updatePublishConfig", "initOrUnlock", "publishIdentity"],
  );
  const [, register] = calls[1];
  assert.deepEqual(register, {
    endpoint: "https://example.io",
    subject: "fome@dmp.example.io",
    passphrase: "pass phrase",
  });
  const [, save] = calls[2];
  assert.deepEqual(save, {
    username: "fome",
    publish: {
      zone: "dmp.example.io",
      server: "example.io:53",
      tsig_key_name: "fome-new.dmp.example.io.",
      tsig_algorithm: "hmac-sha256",
      tsig_secret_base64: "c2VjcmV0",
      tsig_expires_at: 1_900_000_000,
    },
    // The save rewrites the whole config, so the chosen resolvers go back in.
    resolvers: ["9.9.9.9"],
  });
  // claim_via is left out so the host keeps what is on disk.
  assert.equal("claim_via" in save, false);
  assert.deepEqual(calls[3][1], { username: "fome", passphrase: "pass phrase" });
  assert.equal(result.endpoint, "https://example.io");
  assert.equal(result.expiresAt, 1_900_000_000);
  assert.equal(result.identity.tsig_expires_at, 1_900_000_000);
});

test("no chosen resolvers stays as defaults rather than an empty list", async () => {
  api.getIdentityConfig = async () => ({ username: "fome", publish: PUBLISH, resolvers: [], claim_via: [] });
  await renewPublishingKey(ACTIVE, "pw");
  const save = calls.find(([name]) => name === "updatePublishConfig")[1];
  assert.equal(save.resolvers, null);
});

test("a custom port survives when the node stays the same, and resets when it moves", async () => {
  api.getIdentityConfig = async () => ({
    username: "fome",
    publish: { ...PUBLISH, server: "example.io:5353" },
    resolvers: [],
    claim_via: [],
  });
  await renewPublishingKey(ACTIVE, "pw");
  assert.equal(calls.find(([n]) => n === "updatePublishConfig")[1].publish.server, "example.io:5353");

  calls = [];
  api.registerTsig = async () => ({ ...REGISTERED, dns_server: "other.example.net" });
  await renewPublishingKey(ACTIVE, "pw");
  assert.equal(calls.find(([n]) => n === "updatePublishConfig")[1].publish.server, "other.example.net:53");
});

test("a refused registration stops before anything is saved", async () => {
  failWith("registerTsig", { kind: "validation", message: "passphrase does not match the active identity's signing key" });
  await assert.rejects(renewPublishingKey(ACTIVE, "wrong"), (err) => {
    assert.ok(err instanceof RenewKeyError);
    assert.equal(err.step, "register");
    assert.equal(
      err.message,
      "The node did not issue a new key: passphrase does not match the active identity's signing key",
    );
    return true;
  });
  assert.deepEqual(calls.map(([name]) => name), ["getIdentityConfig", "registerTsig"]);
});

test("an identity with no publishing destination is sent to Settings, not to a node", async () => {
  api.getIdentityConfig = async () => ({ username: "fome", publish: null, resolvers: [], claim_via: [] });
  await assert.rejects(renewPublishingKey(ACTIVE, "pw"), (err) => {
    assert.equal(err.step, "register");
    assert.match(err.message, /add one in Settings$/);
    return true;
  });
  assert.deepEqual(calls, []);
});

test("each later step reports what already happened", async () => {
  const cases = [
    ["updatePublishConfig", "save", /^The node issued a new key, but saving it failed: disk full\. Press Renew key/],
    ["initOrUnlock", "unlock", /^The new key is saved, but unlocking with it failed: disk full\. Unlock the identity/],
    ["publishIdentity", "publish", /^The new key is saved, but publishing with it failed: disk full$/],
  ];
  for (const [name, step, message] of cases) {
    stubApi();
    failWith(name, { kind: "io", message: "disk full" });
    await assert.rejects(renewPublishingKey(ACTIVE, "pw"), (err) => {
      assert.equal(err.step, step);
      assert.match(err.message, message);
      return true;
    });
    assert.equal(calls.at(-1)[0], name, `${step} is the last call made`);
  }
});

test("the node's endpoint is read back from the publish server", () => {
  assert.equal(serverHost("dnsmesh.io:53"), "dnsmesh.io");
  assert.equal(serverHost("dnsmesh.io"), "dnsmesh.io");
  assert.equal(serverHost("192.0.2.1:53"), "192.0.2.1");
  assert.equal(serverHost("[2001:db8::1]:53"), "2001:db8::1");
  assert.equal(serverHost("2001:db8::1"), "2001:db8::1");
  assert.equal(registrationEndpoint({ ...PUBLISH, server: "dnsmesh.io:53" }), "https://dnsmesh.io");
  assert.equal(registrationEndpoint({ ...PUBLISH, server: "[2001:db8::1]:53" }), "https://[2001:db8::1]");
});
