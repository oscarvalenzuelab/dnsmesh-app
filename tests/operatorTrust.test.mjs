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
const { promptFromCheck, promptFromError } = await server.ssrLoadModule(
  "/src/lib/operatorTrust.ts",
);

const changed = {
  status: "changed",
  zone: "dmp.dnsmesh.io",
  endpoint: "https://evil.example",
  offered_spk_hex: "bb",
  pinned_spk_hex: "aa",
  pinned_endpoint: "https://dmp.dnsmesh.io",
  trust_token: "spk:bb",
  needs_consent: true,
  message: "The node at https://evil.example is signed by a different key.",
};

test("a check that needs consent becomes a prompt with its own words and token", () => {
  assert.deepEqual(promptFromCheck(changed), {
    message: changed.message,
    trustToken: "spk:bb",
  });
});

test("a check that needs no consent is no prompt", () => {
  assert.equal(
    promptFromCheck({ ...changed, status: "new", needs_consent: false, message: null, trust_token: "" }),
    null,
  );
});

test("a missing or malformed check is a prompt that cannot be accepted, never a pass", () => {
  for (const bad of [null, undefined, {}, { ...changed, needs_consent: undefined }, { ...changed, needs_consent: "false" },
    { ...changed, needs_consent: false },
    { needs_consent: false },
    { ...changed, status: "bogus", needs_consent: false }]) {
    const p = promptFromCheck(bad);
    assert.ok(p, `fail open on ${JSON.stringify(bad)}`);
    assert.equal(p.trustToken, "");
  }
});

test("a check claiming consent but carrying no token is still a prompt, never a pass", () => {
  // Without a token the user cannot go ahead, but the warning must show.
  const p = promptFromCheck({ ...changed, trust_token: "" });
  assert.equal(p?.message, changed.message);
  assert.equal(p?.trustToken, "");
});

test("a refusal from register_tsig becomes the same prompt", () => {
  const err = { kind: "operator_untrusted", message: changed.message, details: changed };
  assert.deepEqual(promptFromError(err), { message: changed.message, trustToken: "spk:bb" });
});

test("any other error is not an operator prompt", () => {
  assert.equal(promptFromError({ kind: "registration_failed", message: "x", details: changed }), null);
  assert.equal(promptFromError(new Error("boom")), null);
  assert.equal(promptFromError("text"), null);
  assert.equal(promptFromError({ kind: "operator_untrusted", message: "x", details: null })?.trustToken, "");
});
