// Whether Settings may tell the user this identity is registered to
// publish. Kept out of the component so it can be tested: the version
// inlined there read the config alone and said REGISTERED over a backend
// that could not sign a single UPDATE.

/** Just the fields this decision needs, so tests need no fixtures. */
export interface RegistrationInputs {
  /** The TSIG key name in the on-disk config, if a publish block exists. */
  tsigKeyName: string | null | undefined;
  /** The host's own answer: can it actually publish right now? */
  publishConfigured: boolean | null | undefined;
}

/**
 * True only when the config names a key AND the host confirms it can
 * publish with it.
 *
 * Both halves are required because they fail independently. The config
 * points at a `tsig_secret_path`; the file can be missing, and on Linux
 * the secret may live in the OS keyring instead, which can be locked or
 * empty. In either case the host builds a writer that cannot sign and
 * reports `publish_configured: false` while the config still looks
 * complete. Trusting the config alone is what let the page show
 * REGISTERED while every send failed with "send requires a configured
 * publish (TSIG) destination" -- and between a green screen and an error
 * message, people believe the screen.
 *
 * `publishConfigured` is `undefined` while no identity is unlocked. That
 * is "not known to work", not "working", so it reads false: an identity
 * nobody has unlocked cannot publish anyway.
 */
export function isRegisteredToPublish(input: RegistrationInputs): boolean {
  const named =
    typeof input.tsigKeyName === "string" && input.tsigKeyName.trim().length > 0;
  return named && input.publishConfigured === true;
}

/** What a node answered when it minted a key, plus who asked. */
export interface MintedKeyCheck {
  /** The zone the node says it will accept UPDATEs for. */
  zone: string | null | undefined;
  /** The TSIG algorithm the node chose. */
  algorithm: string | null | undefined;
  /** The host:port the node says to send updates to. */
  server: string | null | undefined;
  /** The endpoint we actually registered with, e.g. `https://dnsmesh.de`. */
  askedEndpoint: string | null | undefined;
  /** The domain of the identity that asked, e.g. `dmp.dnsmesh.io`. */
  identityDomain: string;
}

/** `null` when the answer is ordinary; otherwise why a human should look. */
export type MintedKeyConcern = string | null;

/** The algorithms the writer can actually sign with. */
const ALLOWED_ALGORITHMS = ["hmac-sha256", "hmac-sha384", "hmac-sha512"];

/**
 * Whether a freshly minted key may be written to disk without asking.
 *
 * Registration used to end at a Save button the user pressed, which was
 * also, accidentally, the only moment a human saw the zone and server a
 * node had chosen. Saving automatically is better for the common case and
 * removes that look, so the values a node sends are checked here instead.
 *
 * A node serving `a.b.example.com` legitimately answers with that zone or
 * an ancestor of it. Anything else -- an unrelated zone, or a subdomain the
 * identity does not live in -- is not necessarily an attack, but it is not
 * something to write to disk unseen: the publish block is a credential and
 * a destination for everything this identity ever publishes.
 *
 * Returns a sentence naming the surprise, for the page to show beside a
 * Save button, or `null` to go ahead.
 */
export function mintedKeyConcern(input: MintedKeyCheck): MintedKeyConcern {
  const domain = input.identityDomain.trim().toLowerCase().replace(/\.$/, "");
  const zone = (input.zone ?? "").trim().toLowerCase().replace(/\.$/, "");
  const algorithm = (input.algorithm ?? "").trim().toLowerCase().replace(/\.$/, "");

  if (!zone) {
    return "The node did not say which zone it will accept updates for.";
  }
  // The zone must be the identity's domain or an ancestor of it. Compared
  // label-wise, so `evil-dnsmesh.io` cannot pass as a parent of
  // `dnsmesh.io` on a suffix test.
  const sameOrAncestor = domain === zone || domain.endsWith("." + zone);
  if (!sameOrAncestor) {
    return (
      `The node offered to publish zone "${zone}", which is not ` +
      `"${domain}" or a parent of it. Check this is the right node ` +
      `before saving.`
    );
  }
  if (!ALLOWED_ALGORITHMS.includes(algorithm)) {
    return (
      `The node chose TSIG algorithm "${algorithm || "(none)"}", which ` +
      `this app cannot sign with. Check this is the right node before saving.`
    );
  }
  // The zone says what may be written; the server says where it is sent,
  // and that is the half that decides who sees this identity's traffic.
  // A node answering with somebody else's address points publishing away
  // from the operator the user chose, and the zone check cannot see it.
  const asked = hostOf(input.askedEndpoint);
  const offered = hostOf(input.server);
  if (!offered) {
    return "The node did not say which server to send updates to.";
  }
  if (asked && offered !== asked) {
    return (
      `You registered with "${asked}", but the node asked for updates to ` +
      `be sent to "${offered}" instead. Check this is the right node ` +
      `before saving.`
    );
  }
  return null;
}

/** The hostname of a URL or a bare `host:port`, lowercased, or `""`. */
function hostOf(value: string | null | undefined): string {
  const raw = (value ?? "").trim().toLowerCase().replace(/\.$/, "");
  if (!raw) return "";
  try {
    // A bare `host:port` is not a URL; `example.com:53` would otherwise
    // parse with "example.com" as the scheme.
    if (/^[a-z][a-z0-9+.-]*:\/\//.test(raw)) return new URL(raw).hostname;
  } catch {
    return raw;
  }
  const noPort = raw.replace(/:\d+$/, "");
  return noPort.replace(/\.$/, "");
}
