// What the banner above every page says about this computer's hold on the
// account: another computer is in use, or the login key the node gave this
// computer is about to run out or has. Each sentence names its button, and
// `button` is that button's exact label.

import { describeDuration } from "$lib/identityHealth";

/** Warn this long before the node stops accepting the login key. */
export const KEY_WARNING_SECONDS = 14 * 24 * 60 * 60;

export interface BannerInput {
  inUseHere: boolean;
  /** Unix seconds, `null` when the node gave no expiry. */
  keyExpiresAt: number | null;
  /** Unix seconds. */
  now: number;
}

export interface AccountBanner {
  tone: "warn" | "alarm";
  title: string;
  text: string;
  button: "Use it here" | "Renew key";
}

const RENEW = "Renew key";
const USE_HERE = "Use it here";

export function accountBanner({ inUseHere, keyExpiresAt, now }: BannerInput): AccountBanner | null {
  // An expired key explains a refused write better than "another computer",
  // and the fix is the same: register a new key here.
  if (keyExpiresAt !== null && now >= keyExpiresAt) {
    return {
      tone: "alarm",
      title: "Your publishing key has run out",
      text:
        `Its end date passed ${describeDuration(now - keyExpiresAt)} ago, so the node no longer ` +
        `accepts it and nothing you publish reaches people. Enter your passphrase and press ${RENEW} to get a new one. ` +
        `This also makes this computer the one in use, and any other computer stops publishing.`,
      button: RENEW,
    };
  }
  if (!inUseHere) {
    return {
      tone: "warn",
      title: "Your account is in use on another computer",
      text:
        "Or every computer was signed out. New messages go to the computer in use, not this " +
        `one. Enter your passphrase and press ${USE_HERE} to use it on this computer.`,
      button: USE_HERE,
    };
  }
  if (keyExpiresAt !== null && keyExpiresAt - now <= KEY_WARNING_SECONDS) {
    return {
      tone: "warn",
      title: `Your publishing key runs out in ${describeDuration(keyExpiresAt - now)}`,
      text:
        "After that, nothing you publish reaches people until you get a new one. Enter your " +
        `passphrase and press ${RENEW} now. Only this computer keeps publishing after that.`,
      button: RENEW,
    };
  }
  return null;
}
