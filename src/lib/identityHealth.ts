// Turns what DNS says about the active identity into warnings a person
// can act on. Every sentence ends by naming the button that fixes it, and
// `button` is that button's exact label, so the text and the control the
// page renders beside it cannot drift apart.

import type { IdentityHealth } from "$lib/api";

/** Warn when the last live prekey expires within this many seconds. */
export const PREKEY_WARNING_SECONDS = 6 * 60 * 60;

export type WarningAction = "publish" | "refresh_prekeys" | "recheck" | "settings";

export interface IdentityWarning {
  /** `alarm`: nobody can reach you. `warn`: reachable, but act soon.
   * `unknown`: the app could not look, which says nothing either way. */
  tone: "alarm" | "warn" | "unknown";
  text: string;
  action: WarningAction;
  button: string;
  /** A second button the sentence also names. */
  secondary?: { action: WarningAction; button: string };
}

export interface WarningInput {
  /** `null` until the first check has finished. */
  health: IdentityHealth | null;
  publishConfigured: boolean;
  /** Reason the last background republish failed, if it did. */
  republishError: string | null;
  /** Unix seconds. */
  now: number;
}

const SETTINGS = "Open Settings";
const RECHECK = "Check again";

export function describeDuration(seconds: number): string {
  if (seconds < 3600) return "under an hour";
  const hours = Math.floor(seconds / 3600);
  if (hours < 48) return hours === 1 ? "1 hour" : `${hours} hours`;
  return `${Math.floor(hours / 24)} days`;
}

export function identityWarnings(input: WarningInput): IdentityWarning[] {
  const { health, publishConfigured, republishError, now } = input;
  if (!health) return [];
  const out: IdentityWarning[] = [];
  const { record, prekeys } = health;

  // A fix that needs a publishing destination points at Settings instead
  // when this identity has none, since the button itself is disabled.
  const fix = (
    tone: IdentityWarning["tone"],
    problem: string,
    action: "publish" | "refresh_prekeys",
    button: string,
    suffix = "",
  ): IdentityWarning =>
    publishConfigured
      ? { tone, text: `${problem} Press ${button}${suffix}.`, action, button }
      : {
          tone,
          text: `${problem} This identity has nowhere to publish: press ${SETTINGS} to add a publishing destination.`,
          action: "settings",
          button: SETTINGS,
        };

  if (record.status === "unknown") {
    out.push({
      tone: "unknown",
      text: `Could not check whether people can reach you (${record.reason}). Check your connection, then press ${RECHECK}.`,
      action: "recheck",
      button: RECHECK,
    });
  } else if (record.status === "not_found") {
    // Nothing in the zone answered, so this may be unpublished or unreachable.
    const found = "We could not find your identity in DNS.";
    const down = `If you have, your node or network may be down; press ${RECHECK} later.`;
    out.push(
      publishConfigured
        ? {
            tone: "warn",
            text: `${found} If you have not published it yet, press Publish identity. ${down}`,
            action: "publish",
            button: "Publish identity",
            secondary: { action: "recheck", button: RECHECK },
          }
        : {
            tone: "warn",
            text: `${found} This identity has nowhere to publish: press ${SETTINGS} to add a publishing destination.`,
            action: "settings",
            button: SETTINGS,
          },
    );
  } else if (record.status === "not_published") {
    out.push(fix("alarm", "Nobody can message you yet: your identity is not in DNS.", "publish", "Publish identity"));
  } else {
    const expiresAt = record.published_at + health.record_ttl_seconds;
    if (now >= expiresAt) {
      out.push(
        fix(
          "alarm",
          `Your identity record expired ${describeDuration(now - expiresAt)} ago, so people may not be able to reach you.`,
          "publish",
          "Re-publish",
        ),
      );
    } else if (republishError) {
      out.push(
        fix(
          "warn",
          `The app could not refresh your identity record (${republishError}).`,
          "publish",
          "Re-publish",
          " to try again",
        ),
      );
    }
  }

  // One Settings nudge is enough; a second would say the same thing.
  if (!publishConfigured && out.some((w) => w.action === "settings")) return out;

  if (prekeys.status === "unknown") {
    // The record warning above already says nothing answered.
    if (record.status !== "unknown" && record.status !== "not_found") {
      out.push({
        tone: "unknown",
        text: `Could not check your prekeys (${prekeys.reason}). Check your connection, then press ${RECHECK}.`,
        action: "recheck",
        button: RECHECK,
      });
    }
    return out;
  }

  // Senders skip a prekey once `now > exp`, so one expiring this second is still usable.
  const live = prekeys.expiries.filter((exp) => exp >= now);
  const forwardSecrecy = "messages sent to you lose forward secrecy.";
  if (live.length === 0) {
    const last = prekeys.expiries.length ? Math.max(...prekeys.expiries) : null;
    const problem =
      last === null
        ? `You have no prekeys in DNS, so ${forwardSecrecy}`
        : `Your prekeys expired ${describeDuration(now - last)} ago, so ${forwardSecrecy}`;
    out.push(fix("warn", problem, "refresh_prekeys", "Refresh prekeys"));
  } else {
    const remaining = Math.max(...live) - now;
    if (remaining <= PREKEY_WARNING_SECONDS) {
      out.push(
        fix(
          "warn",
          `Your prekeys run out in ${describeDuration(remaining)}. After that, ${forwardSecrecy}`,
          "refresh_prekeys",
          "Refresh prekeys",
        ),
      );
    }
  }
  return out;
}
