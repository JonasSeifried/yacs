// What this browser keeps in `localStorage`: its spaces, the relay's token
// and the device's name. Plain data, no WASM, so it can be tested as is.

const STORAGE_KEY = "yacs.spaces";
/** Before spaces: one pairing, `{ secret, token, deviceName }`. */
const LEGACY_KEY = "yacs.pairing";
export const DEFAULT_SPACE_NAME = "My devices";
/** As in the apps (`yacs_client::spaces`). */
const MAX_NAME_CHARS = 64;

/**
 * What this browser keeps. The app only talks to the relay that served it, so
 * unlike the apps' lists (`yacs_client::spaces`) spaces carry no relay, and
 * there's one token. The first space is the one in use.
 */
export interface Stored {
  spaces: StoredSpace[];
  token: string | null;
  deviceName: string;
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

export function session(stored: Stored | null): Session | null {
  const space = stored?.spaces[0];
  return space ? { secret: space.secret, token: stored!.token, deviceName: stored!.deviceName } : null;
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

export function renameSpace(stored: Stored, name: string): Stored {
  const [space, ...rest] = stored.spaces;
  const cleaned = cleanName(name);
  if (!space || !cleaned) return stored;
  return save({ ...stored, spaces: [{ ...space, name: cleaned }, ...rest] });
}

/** Another device joined the space in use, or the user is done adding them. */
export function notAlone(stored: Stored): Stored {
  const [space, ...rest] = stored.spaces;
  if (!space?.alone) return stored;
  const { alone: _, ...kept } = space;
  return save({ ...stored, spaces: [kept, ...rest] });
}

/** Forgets the space in use. The device name stays. */
export function leaveSpace(stored: Stored): Stored {
  const spaces = stored.spaces.slice(1);
  return save({ ...stored, spaces, token: spaces.length ? stored.token : null });
}

export function saveDeviceName(stored: Stored, deviceName: string): Stored {
  return save({ ...stored, deviceName: deviceName.trim() || stored.deviceName });
}
