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

/**
 * Storage as it is now, which another window or tab may have changed since
 * `view` was read (joining a space from a link in the browser while the
 * installed app is open, say), with this window's space still shown. Every
 * change starts from it, so nothing another window saved is written over.
 */
function fresh(view: Stored): Stored {
  const now = loadStored();
  if (!now) return view;
  const shown = activeSpace(view);
  const channel = shown && channelOf(shown.secret);
  return now.spaces.some((s) => channelOf(s.secret) === channel) ? { ...now, active: channel! } : now;
}

/**
 * What this window shows after another one changed storage: the same space,
 * unless it's gone (left there), then the one storage shows. Null if this
 * browser is in no space now.
 */
export function reloadStored(view: Stored | null): Stored | null {
  return view ? fresh(view) : loadStored();
}

/** Shows the space with this channel id. */
export function showSpace(view: Stored, channel: string): Stored {
  const stored = fresh(view);
  if (!stored.spaces.some((s) => channelOf(s.secret) === channel)) return stored;
  return save({ ...stored, active: channel });
}

/** Puts `space` in place of the shown one, keeping its name (a reset space), and shows it. */
export function replaceSpace(view: Stored, space: StoredSpace): Stored {
  const shown = activeSpace(view);
  const stored = fresh(view);
  const old = shown && stored.spaces.find((s) => channelOf(s.secret) === channelOf(shown.secret));
  // Left in another window meanwhile: the reset space is added, not lost.
  const spaces = old
    ? stored.spaces.map((s) => (s === old ? { ...space, name: old.name } : s))
    : [...stored.spaces, { ...space, name: shown?.name ?? space.name }];
  return save({ ...stored, spaces, active: channelOf(space.secret) });
}

/** Changes the shown space, as storage has it now. Nothing if it was left in another window. */
function changeActive(view: Stored, change: (space: StoredSpace) => StoredSpace | null): Stored {
  const shown = activeSpace(view);
  if (!shown) return view;
  const stored = fresh(view);
  const space = stored.spaces.find((s) => channelOf(s.secret) === channelOf(shown.secret));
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

/** Calls `changed` when another window or tab changes this browser's spaces. */
export function watchStored(changed: () => void): () => void {
  const onStorage = (e: StorageEvent) => {
    if (e.key === STORAGE_KEY || e.key === null) changed();
  };
  window.addEventListener("storage", onStorage);
  return () => window.removeEventListener("storage", onStorage);
}

/** Trimmed, whitespace collapsed, at most 64 characters; empty if blank. */
export function cleanName(name: string): string {
  return Array.from(name.trim().replace(/\s+/g, " ")).slice(0, MAX_NAME_CHARS).join("").trimEnd();
}

/** Renames the shown space. */
export function renameSpace(view: Stored, name: string): Stored {
  const cleaned = cleanName(name);
  if (!cleaned) return view;
  return changeActive(view, (space) => ({ ...space, name: cleaned }));
}

/** Another device joined the shown space, or the user is done adding them. */
export function notAlone(view: Stored): Stored {
  if (!activeSpace(view)?.alone) return view;
  return changeActive(view, ({ alone: _, ...kept }) => kept);
}

/** Forgets the shown space; the first one left is shown. The device name stays. */
export function leaveSpace(view: Stored): Stored {
  const left = changeActive(view, () => null);
  const { active: _, ...rest } = left;
  return save({ ...rest, token: rest.spaces.length ? rest.token : null });
}

export function saveDeviceName(view: Stored, deviceName: string): Stored {
  const stored = fresh(view);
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
export function updateSeen(view: Stored, change: (seen: Seen) => void): Seen {
  const seen = loadSeen();
  change(seen);
  // As stored now: a space joined in another window keeps its own.
  const channels = new Set((loadStored() ?? view).spaces.map((s) => channelOf(s.secret)));
  for (const channel of Object.keys(seen)) if (!channels.has(channel)) delete seen[channel];
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen));
  } catch {
    // Only the dots suffer.
  }
  return seen;
}
