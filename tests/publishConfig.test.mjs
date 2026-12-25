import assert from "node:assert/strict";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";

const server = await createServer({
  configFile: false,
  resolve: { alias: { $lib: fileURLToPath(new URL("../src/lib", import.meta.url)) } },
  server: { middlewareMode: true, ws: false, hmr: false, watch: null },
});
after(() => server.close());
const { registeredPublish } = await server.ssrLoadModule("/src/lib/publishConfig.ts");

const registered = {
  key_name: "k", algorithm: "hmac-sha256", secret_base64: "c2VjcmV0",
  dns_zone: "z.test", dns_server: "1.2.3.4", expires_at: null,
  endpoint: "https://node.z.test",
};

test("the publish block saved after register_tsig carries the node endpoint", () => {
  const block = registeredPublish(registered, "fallback.test");
  assert.equal(block.endpoint, "https://node.z.test");
  assert.equal(block.zone, "z.test");
  assert.equal(block.server, "1.2.3.4:53");
  assert.equal(block.tsig_secret_base64, "c2VjcmV0");
});

test("an empty zone falls back to the identity domain", () => {
  assert.equal(registeredPublish({ ...registered, dns_zone: "" }, "fallback.test").zone, "fallback.test");
});

test("the saved publish block carries the key's expiry, or none when the node gave none", () => {
  assert.equal(registeredPublish({ ...registered, expires_at: 1_900_000_000 }, "f.test").tsig_expires_at, 1_900_000_000);
  assert.equal(registeredPublish(registered, "f.test").tsig_expires_at, null);
});
