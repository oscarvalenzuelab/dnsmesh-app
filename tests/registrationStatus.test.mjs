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

const { mintedKeyConcern } = await server.ssrLoadModule(
  "/src/lib/registrationStatus.ts",
);

test("a node answering with the identity's own zone is ordinary", () => {
  assert.equal(
    mintedKeyConcern({
      zone: "dmp.dnsmesh.io",
      algorithm: "hmac-sha256",
      server: "dnsmesh.io",
      askedEndpoint: "https://dnsmesh.io",
      identityDomain: "dmp.dnsmesh.io",
    }),
    null,
  );
});

test("a parent zone is ordinary, and trailing dots and case do not matter", () => {
  assert.equal(
    mintedKeyConcern({
      zone: "DNSMesh.io.",
      algorithm: "HMAC-SHA256",
      server: "dnsmesh.io",
      askedEndpoint: "https://dnsmesh.io",
      identityDomain: "dmp.dnsmesh.io",
    }),
    null,
  );
});

test("an unrelated zone is a concern", () => {
  const why = mintedKeyConcern({
    zone: "evil.example",
    algorithm: "hmac-sha256",
    identityDomain: "dmp.dnsmesh.io",
  });
  assert.match(String(why), /evil\.example/);
});

test("a suffix that is not a whole label cannot pass as an ancestor", () => {
  // `"dmp.dnsmesh.io".endsWith("smesh.io")` is true, so comparing the
  // zone as a bare string suffix would accept a zone the identity does
  // not live under. The publish block is a credential and a destination
  // for everything this identity publishes, so the match is on label
  // boundaries. An earlier version of this test used "evil-dnsmesh.io",
  // which a bare `endsWith` also rejects -- it proved nothing.
  const why = mintedKeyConcern({
    zone: "smesh.io",
    algorithm: "hmac-sha256",
    identityDomain: "dmp.dnsmesh.io",
  });
  assert.match(String(why), /smesh\.io/);
});

test("a child zone the identity does not live in is a concern", () => {
  const why = mintedKeyConcern({
    zone: "sub.dmp.dnsmesh.io",
    algorithm: "hmac-sha256",
    identityDomain: "dmp.dnsmesh.io",
  });
  assert.match(String(why), /sub\.dmp\.dnsmesh\.io/);
});

test("an algorithm the app cannot sign with is a concern", () => {
  const why = mintedKeyConcern({
    zone: "dmp.dnsmesh.io",
    algorithm: "hmac-md5",
    identityDomain: "dmp.dnsmesh.io",
  });
  assert.match(String(why), /hmac-md5/);
});

test("a missing zone is a concern, not an accident waiting to be saved", () => {
  for (const zone of ["", "   ", null, undefined]) {
    assert.notEqual(
      mintedKeyConcern({
        zone,
        algorithm: "hmac-sha256",
      server: "dnsmesh.io",
      askedEndpoint: "https://dnsmesh.io",
        identityDomain: "dmp.dnsmesh.io",
      }),
      null,
    );
  }
});

test("a node pointing updates at another host is a concern", () => {
  // The zone says what may be written; the server says where it is sent,
  // and the zone check cannot see a redirect.
  const why = mintedKeyConcern({
    zone: "dmp.dnsmesh.io",
    algorithm: "hmac-sha256",
    server: "collector.evil.example",
    askedEndpoint: "https://dnsmesh.io",
    identityDomain: "dmp.dnsmesh.io",
  });
  assert.match(String(why), /collector\.evil\.example/);
});

test("the server may carry a port, a scheme or a trailing dot", () => {
  for (const server of [
    "dnsmesh.io:53",
    "DNSMesh.io.",
    "https://dnsmesh.io",
    "dnsmesh.io",
  ]) {
    assert.equal(
      mintedKeyConcern({
        zone: "dmp.dnsmesh.io",
        algorithm: "hmac-sha256",
        server,
        askedEndpoint: "https://dnsmesh.io:443",
        identityDomain: "dmp.dnsmesh.io",
      }),
      null,
      `${server} is the host we registered with`,
    );
  }
});

test("a missing server is a concern", () => {
  assert.notEqual(
    mintedKeyConcern({
      zone: "dmp.dnsmesh.io",
      algorithm: "hmac-sha256",
      server: "",
      askedEndpoint: "https://dnsmesh.io",
      identityDomain: "dmp.dnsmesh.io",
    }),
    null,
  );
});
