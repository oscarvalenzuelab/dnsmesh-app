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
