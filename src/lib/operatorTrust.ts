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

/** A prompt when the check needs consent, otherwise `null`. */
export function promptFromCheck(check: OperatorCheck | null | undefined): OperatorPrompt | null {
  if (!check || check.needs_consent !== true) return null;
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
