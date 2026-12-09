// What this browser keeps in `localStorage`: its spaces, the relay's token
// and the device's name. Plain data, no WASM, so it can be tested as is.

const STORAGE_KEY = "yacs.spaces";
/** Before spaces: one pairing, `{ secret, token, deviceName }`. */
const LEGACY_KEY = "yacs.pairing";
export const DEFAULT_SPACE_NAME = "My devices";
/** What a device calls a space it starts after the first. */
export const NEW_SPACE_NAME = "New space";
/** As in the apps (`yacs_client::spaces`). */
const MAX_NAME_CHARS = 64;

/**
 * What this browser keeps. The app only talks to the relay that served it, so
 * unlike the apps' lists (`yacs_client::spaces`) spaces carry no relay, and
 * there's one token. Spaces are in the user's order; the one shown is
 * `active`, else the first. Builds before 0.9 show the first one and keep
 * `active` as it is.
 */
export interface Stored {
  spaces: StoredSpace[];
  token: string | null;
  deviceName: string;
  /** The channel id (`channelOf`) of the space shown. */
  active?: string;
}

export interface StoredSpace {
  /** This device's own name for it. */
  name: string;
  /** `v1.<channel id>.<key>`, see `Pairing::to_secret` in yacs-core. */
  secret: string;
  /**
   * This device started the space and no device has joined through it yet,
   * so Home offers to add one.
   */
  alone?: boolean;
}

/** The space a `WebClient` works with. */
export interface Session {
  secret: string;
  token: string | null;
  deviceName: string;
}

/** The channel id in a space's secret, `v1.<channel>.<key>`: not a secret itself. */
export function channelOf(secret: string): string {
  return secret.split(".")[1] ?? secret;
}

/** The space shown: `active`, or the first if that's unset or gone. */
export function activeSpace(stored: Stored | null): StoredSpace | null {
  if (!stored) return null;
  return stored.spaces.find((s) => channelOf(s.secret) === stored.active) ?? stored.spaces[0] ?? null;
}

export function session(stored: Stored | null): Session | null {
  const space = activeSpace(stored);
  return space ? { secret: space.secret, token: stored!.token, deviceName: stored!.deviceName } : null;
}

/** A session for another of the stored spaces, e.g. to look for new clips there. */
export function sessionFor(stored: Stored, space: StoredSpace): Session {
  return { secret: space.secret, token: stored.token, deviceName: stored.deviceName };
}

/**
 * Adds `space` after the others and shows it. A space that's there already
 * keeps its name and place. `token`: the relay's, if one was given (none
 * keeps the one stored).
 */
export function addSpace(stored: Stored | null, space: StoredSpace, token: string | null, deviceName: string): Stored {
  const channel = channelOf(space.secret);
  const spaces = stored?.spaces ?? [];
  const there = spaces.some((s) => channelOf(s.secret) === channel);
  return save({
    spaces: there ? spaces : [...spaces, space],
    token: token?.trim() || stored?.token || null,
    deviceName: deviceName.trim() || stored?.deviceName || "Phone",
    active: channel,
  });
}

/** Shows the space with this channel id. */
export function showSpace(stored: Stored, channel: string): Stored {
  if (!stored.spaces.some((s) => channelOf(s.secret) === channel)) return stored;
  return save({ ...stored, active: channel });
}

/** Puts `space` in place of the shown one, keeping its name (a reset space), and shows it. */
export function replaceSpace(stored: Stored, space: StoredSpace): Stored {
  const old = activeSpace(stored);
  if (!old) return stored;
  const spaces = stored.spaces.map((s) => (s === old ? { ...space, name: old.name } : s));
  return save({ ...stored, spaces, active: channelOf(space.secret) });
}

/** Changes the shown space. */
function changeActive(stored: Stored, change: (space: StoredSpace) => StoredSpace | null): Stored {
  const space = activeSpace(stored);
  if (!space) return stored;
  const next = change(space);
  const spaces = stored.spaces.flatMap((s) => (s !== space ? [s] : next ? [next] : []));
  return save({ ...stored, spaces });
}

/** Null if this browser was never in a space. A pairing from before spaces becomes "My devices". */
export function loadStored(): Stored | null {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) return JSON.parse(raw) as Stored;
    const legacy = localStorage.getItem(LEGACY_KEY);
    if (!legacy) return null;
    const { secret, token, deviceName } = JSON.parse(legacy) as Session;
    const stored = save({ spaces: [{ name: DEFAULT_SPACE_NAME, secret }], token, deviceName });
    localStorage.removeItem(LEGACY_KEY);
    return stored;
  } catch {
    return null;
  }
}

export function save(stored: Stored): Stored {
  localStorage.setItem(STORAGE_KEY, JSON.stringify(stored));
  return stored;
}

/** Trimmed, whitespace collapsed, at most 64 characters; empty if blank. */
export function cleanName(name: string): string {
  return Array.from(name.trim().replace(/\s+/g, " ")).slice(0, MAX_NAME_CHARS).join("").trimEnd();
}

/** Renames the shown space. */
export function renameSpace(stored: Stored, name: string): Stored {
  const cleaned = cleanName(name);
  if (!cleaned) return stored;
  return changeActive(stored, (space) => ({ ...space, name: cleaned }));
}

/** Another device joined the shown space, or the user is done adding them. */
export function notAlone(stored: Stored): Stored {
  if (!activeSpace(stored)?.alone) return stored;
  return changeActive(stored, ({ alone: _, ...kept }) => kept);
}

/** Forgets the shown space; the first one left is shown. The device name stays. */
export function leaveSpace(stored: Stored): Stored {
  const left = changeActive(stored, () => null);
  const { active: _, ...rest } = left;
  return save({ ...rest, token: rest.spaces.length ? stored.token : null });
}

export function saveDeviceName(stored: Stored, deviceName: string): Stored {
  return save({ ...stored, deviceName: deviceName.trim() || stored.deviceName });
}

const SEEN_KEY = "yacs.seen";

/** By channel id: the newest clip id listed while that space was shown (see `shared/seen`). */
export type Seen = Record<string, string>;

export function loadSeen(): Seen {
  try {
    return (JSON.parse(localStorage.getItem(SEEN_KEY) ?? "{}") as Seen) ?? {};
  } catch {
    return {};
  }
}

/** Changes what was seen, without spaces this browser has left. */
export function updateSeen(stored: Stored, change: (seen: Seen) => void): Seen {
  const seen = loadSeen();
  change(seen);
  const channels = new Set(stored.spaces.map((s) => channelOf(s.secret)));
  for (const channel of Object.keys(seen)) if (!channels.has(channel)) delete seen[channel];
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen));
  } catch {
    // Only the dots suffer.
  }
  return seen;
}
