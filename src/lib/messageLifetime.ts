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
// Longer, because a group has more people to wait for.
export const DEFAULT_GROUP_MESSAGE_LIFETIME = MESSAGE_LIFETIMES[3].seconds;

const privateKey = (identity: string) =>
  `dnsmesh.message.lifetime.v1.${identity}`;
const groupKey = (identity: string) => `dnsmesh.group.lifetime.v1.${identity}`;

function read(key: string, fallback: number): number {
  const saved = Number(localStorage.getItem(key));
  return MESSAGE_LIFETIMES.some((l) => l.seconds === saved) ? saved : fallback;
}

export function getMessageLifetime(identity: string): number {
  return read(privateKey(identity), DEFAULT_MESSAGE_LIFETIME);
}

export function setMessageLifetime(identity: string, seconds: number): void {
  localStorage.setItem(privateKey(identity), String(seconds));
}

export function getGroupMessageLifetime(identity: string): number {
  return read(groupKey(identity), DEFAULT_GROUP_MESSAGE_LIFETIME);
}

export function setGroupMessageLifetime(
  identity: string,
  seconds: number,
): void {
  localStorage.setItem(groupKey(identity), String(seconds));
}
