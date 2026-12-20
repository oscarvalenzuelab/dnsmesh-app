// Renew the active identity's publishing (TSIG) key in one step: register
// a fresh key with the node that minted the current one, store it, unlock
// again with the new writer, and publish the identity record with it.
//
// Nodes mint keys for a limited time (90 days by default on dnsmesh.io),
// and once one lapses every publish is refused. This is the same register
// and save the create flow and Settings already do, kept together so a
// person whose key lapsed needs one passphrase prompt instead of three
// pages.

import {
  api,
  errorText,
  type IdentityConfigView,
  type IdentityInfo,
  type PublishConfigView,
  type RegisteredTsig,
} from "$lib/api";

export type RenewStep = "register" | "save" | "unlock" | "publish";

export class RenewKeyError extends Error {
  constructor(
    readonly step: RenewStep,
    readonly reason: unknown,
  ) {
    super(describeFailure(step, reason));
    this.name = "RenewKeyError";
  }
}

function describeFailure(step: RenewStep, cause: unknown): string {
  const why = errorText(cause);
  switch (step) {
    case "register":
      return `The node did not issue a new key: ${why}`;
    case "save":
      return `The node issued a new key, but saving it failed: ${why}. Press Renew key to try again.`;
    case "unlock":
      return `The new key is saved, but unlocking with it failed: ${why}. Unlock the identity again to use it.`;
    case "publish":
      return `The new key is saved, but publishing with it failed: ${why}`;
  }
}

/** Host of a `host:port` publish server, without the port. Handles
 * bracketed IPv6 (`[2001:db8::1]:53`) and a bare host with no port. */
export function serverHost(server: string): string {
  const trimmed = server.trim();
  const bracketed = trimmed.match(/^\[([^\]]+)\](?::\d+)?$/);
  if (bracketed) return bracketed[1];
  const parts = trimmed.split(":");
  // Two or more colons without brackets is a bare IPv6 address.
  if (parts.length === 2 && /^\d+$/.test(parts[1])) return parts[0];
  return trimmed;
}

/** HTTPS endpoint of the node behind a publish block. The create flow and
 * Settings derive the DNS UPDATE host from the node's endpoint, so this
 * is the inverse of that. */
export function registrationEndpoint(publish: PublishConfigView): string {
  const host = serverHost(publish.server);
  return `https://${host.includes(":") ? `[${host}]` : host}`;
}

export interface RenewResult {
  identity: IdentityInfo;
  endpoint: string;
  expiresAt: number | null;
}

/** Renew the key of the unlocked identity `active`. Throws
 * [`RenewKeyError`] naming the step that failed. */
export async function renewPublishingKey(
  active: IdentityInfo,
  passphrase: string,
): Promise<RenewResult> {
  const { username, domain } = active;

  let config: IdentityConfigView;
  let registered: RegisteredTsig;
  let endpoint: string;
  try {
    config = await api.getIdentityConfig(username);
    if (!config.publish) {
      throw new Error("this identity has no publishing destination; add one in Settings");
    }
    endpoint = registrationEndpoint(config.publish);
    registered = await api.registerTsig({
      endpoint,
      subject: `${username}@${domain}`,
      passphrase,
    });
  } catch (err) {
    throw new RenewKeyError("register", err);
  }

  const previous: PublishConfigView = config.publish!;
  // Keep a custom port the user set, as long as the node did not move.
  const server =
    serverHost(previous.server) === registered.dns_server
      ? previous.server
      : `${registered.dns_server}:53`;
  try {
    await api.updatePublishConfig({
      username,
      publish: {
        zone: registered.dns_zone || previous.zone,
        server,
        tsig_key_name: registered.key_name,
        tsig_algorithm: registered.algorithm || previous.tsig_algorithm,
        tsig_secret_base64: registered.secret_base64,
        tsig_expires_at: registered.expires_at,
      },
      // This call rewrites the whole config: an absent list would erase
      // the resolvers the user picked. `null` keeps "use the defaults".
      resolvers: config.resolvers.length > 0 ? config.resolvers : null,
    });
  } catch (err) {
    throw new RenewKeyError("save", err);
  }

  // Saving drops the unlocked client so the next unlock builds a writer
  // with the new key.
  let identity: IdentityInfo;
  try {
    identity = await api.initOrUnlock({ username, passphrase });
  } catch (err) {
    throw new RenewKeyError("unlock", err);
  }

  try {
    await api.publishIdentity();
  } catch (err) {
    throw new RenewKeyError("publish", err);
  }

  return { identity, endpoint, expiresAt: registered.expires_at };
}
