// How long a message waits on the server for the other person, in seconds.
// Chosen in Settings, kept per identity on this device.

export const MESSAGE_LIFETIMES = [
  { seconds: 3_600, label: "1 hour" },
  { seconds: 21_600, label: "6 hours" },
  { seconds: 43_200, label: "12 hours" },
  // Ten minutes short of a day: servers refuse more than 24 hours, and
  // their clock may be behind ours.
  { seconds: 85_800, label: "About 1 day" },
] as const;

export const DEFAULT_MESSAGE_LIFETIME = MESSAGE_LIFETIMES[0].seconds;

const storageKey = (identity: string) =>
  `dnsmesh.message.lifetime.v1.${identity}`;

export function getMessageLifetime(identity: string): number {
  const saved = Number(localStorage.getItem(storageKey(identity)));
  return MESSAGE_LIFETIMES.some((l) => l.seconds === saved)
    ? saved
    : DEFAULT_MESSAGE_LIFETIME;
}

export function setMessageLifetime(identity: string, seconds: number): void {
  localStorage.setItem(storageKey(identity), String(seconds));
}
