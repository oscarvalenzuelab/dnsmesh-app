// What the sign-up screens show when a node's operator is not the one the
// app remembers for the zone. The rule and the words live in the Rust
// `node_pins` module; this only turns its answer into something a screen
// can hold, whether it arrived from `check_node_operator` or as a refusal
// from `register_tsig`.

/** `check_node_operator`'s answer, and `register_tsig`'s refusal details. */
export interface OperatorCheck {
  status: "new" | "same" | "changed" | "unverified";
  zone: string;
  endpoint: string;
  offered_spk_hex: string | null;
  pinned_spk_hex: string | null;
  pinned_endpoint: string | null;
  trust_token: string;
  needs_consent: boolean;
  message: string | null;
}

/** A warning to show, and the token that says the user accepted it. */
export interface OperatorPrompt {
  message: string;
  /** Pass as `register_tsig`'s `trust` once the user says yes. Empty: they cannot. */
  trustToken: string;
}

const FALLBACK = "This node's operator needs your OK before signing up.";

const UNREADABLE =
  "The app could not tell who runs this node, so it will not sign up with it.";

/**
 * `null` only when the check plainly says no consent is needed. A missing
 * or malformed answer is a prompt nobody can accept: "could not check"
 * must never read as "checked and fine".
 */
export function promptFromCheck(check: OperatorCheck | null | undefined): OperatorPrompt | null {
  if (!check || typeof check.needs_consent !== "boolean") {
    return { message: UNREADABLE, trustToken: "" };
  }
  // No consent only for the two verdicts that mean it; any other pairing
  // is a contradiction, and a contradiction is not a pass.
  if (check.needs_consent === false) {
    if (check.status === "new" || check.status === "same") return null;
    return { message: UNREADABLE, trustToken: "" };
  }
  return {
    message: check.message || FALLBACK,
    trustToken: typeof check.trust_token === "string" ? check.trust_token : "",
  };
}

/** A prompt when `err` is register_tsig refusing an operator, otherwise `null`. */
export function promptFromError(err: unknown): OperatorPrompt | null {
  if (typeof err !== "object" || err === null) return null;
  const e = err as { kind?: unknown; message?: unknown; details?: unknown };
  if (e.kind !== "operator_untrusted") return null;
  const details = (e.details ?? {}) as { trust_token?: unknown };
  return {
    message: typeof e.message === "string" && e.message ? e.message : FALLBACK,
    trustToken: typeof details.trust_token === "string" ? details.trust_token : "",
  };
}
