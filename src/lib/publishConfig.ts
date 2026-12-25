// The publish settings to save after `register_tsig` minted a key.

import type { RegisteredTsig, UpdatePublishArgs } from "$lib/api";

/// Includes the node's address, so the app can reach its HTTP API later.
export function registeredPublish(
  registered: RegisteredTsig,
  fallbackZone: string,
): NonNullable<UpdatePublishArgs["publish"]> {
  return {
    zone: registered.dns_zone || fallbackZone,
    server: `${registered.dns_server}:53`,
    tsig_key_name: registered.key_name,
    tsig_algorithm: registered.algorithm,
    tsig_secret_base64: registered.secret_base64,
    endpoint: registered.endpoint,
    tsig_expires_at: registered.expires_at,
  };
}
