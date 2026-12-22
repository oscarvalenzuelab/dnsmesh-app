import assert from "node:assert/strict";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";

// Same shape as the other suites here: Node cannot import TypeScript, so
// a middleware-mode Vite server transpiles the module under test.
const server = await createServer({
  configFile: false,
  resolve: { alias: { $lib: fileURLToPath(new URL("../src/lib", import.meta.url)) } },
  server: { middlewareMode: true, ws: false, hmr: false, watch: null },
});
after(() => server.close());
const { isRegisteredToPublish } = await server.ssrLoadModule(
  "/src/lib/registrationStatus.ts",
);

test("a named key the host can publish with is registered", () => {
  assert.equal(
    isRegisteredToPublish({ tsigKeyName: "dmp-alkamod", publishConfigured: true }),
    true,
  );
});

test("a named key the host cannot publish with is NOT registered", () => {
  // The exact shape that shipped: config complete on disk, secret file
  // gone or keyring empty, so the host refuses every send while the
  // page said REGISTERED.
  assert.equal(
    isRegisteredToPublish({ tsigKeyName: "dmp-alkamod", publishConfigured: false }),
    false,
  );
});

test("a host that can publish but names no key is not registered", () => {
  assert.equal(isRegisteredToPublish({ tsigKeyName: "", publishConfigured: true }), false);
  assert.equal(isRegisteredToPublish({ tsigKeyName: "   ", publishConfigured: true }), false);
  assert.equal(isRegisteredToPublish({ tsigKeyName: null, publishConfigured: true }), false);
  assert.equal(
    isRegisteredToPublish({ tsigKeyName: undefined, publishConfigured: true }),
    false,
  );
});

test("unknown is not registered", () => {
  // No identity unlocked yet: publish_configured is undefined. That is
  // "not known to work", and an identity nobody unlocked cannot publish.
  assert.equal(
    isRegisteredToPublish({ tsigKeyName: "dmp-alkamod", publishConfigured: undefined }),
    false,
  );
  assert.equal(
    isRegisteredToPublish({ tsigKeyName: "dmp-alkamod", publishConfigured: null }),
    false,
  );
});
