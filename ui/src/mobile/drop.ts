// What the page for a share link (`#drop=v1.…`) says, apart from React.

import { downloadTimes } from "../shared/plan";
import { formatSize, formatWhen } from "../shared/time";
import type { Clip, ClipMeta, DropPreview, DropStatus } from "../shared/types";

/** Who sent it, as its preview says: their name, if they gave one. */
export function sender(preview: { from?: string | null } | null | undefined): string {
  return preview?.from?.trim() || "Someone";
}

/**
 * What the link holds, from its preview: "Alex sent you a text · 75
 * characters", "Someone sent you an image · 2.3 MB". Without one (an older
 * sender), only that something was sent: the relay's size is the encrypted
 * one, not what's in it.
 */
export function previewSummary(preview: DropPreview | null): string {
  const who = sender(preview);
  if (!preview) return `${who} sent you something`;
  const size = formatSize(preview.bytes);
  switch (preview.kind) {
    case "text":
      return `${who} sent you a text · ${preview.chars === 1 ? "1 character" : `${preview.chars} characters`}`;
    case "image":
      return `${who} sent you an image · ${size}`;
    case "files":
      return preview.files === 1 ? `${who} sent you a file · ${size}` : `${who} sent you ${preview.files} files · ${size}`;
    default:
      return `${who} sent you something`;
  }
}

/**
 * How often it may still be opened, and until when: "You can open it once,
 * until today 11:49 PM." Links are opened, whatever they hold: "Download"
 * is only ever a button.
 */
export function opensText(status: DropStatus, now: number, locale?: string, timeZone?: string): string {
  const left = Math.max(1, status.downloads - status.downloaded);
  return `You can open it ${downloadTimes(left)}, until ${formatWhen(status.expires_at_ms, now, locale, timeZone)}.`;
}

/**
 * What to say once its last open is under way. What came with the clip
 * (text, an image, small files) is all here once it's open; big files
 * only count once Download got all of them, so until then it says to.
 */
export function lastOpenNote(big: boolean, downloaded: boolean): { lead: string | null; text: string } {
  if (!big) return { lead: "Last open.", text: "This link is now used up. Copy or save this before you leave the page." };
  if (downloaded) return { lead: null, text: "Downloaded. This link is now used up." };
  return { lead: null, text: "Download it now: this link can't be opened again." };
}

/** Opening it now uses it up: this is its last open. */
export function lastOpen(status: DropStatus): boolean {
  return status.downloads - status.downloaded <= 1;
}

/** A failed request for a share link, readable: the relay says why it's gone (410). */
export function dropError(e: unknown): string {
  const status = (e as { status?: number } | null)?.status;
  if (status === 404) return "This link doesn't exist. Check that you have all of it: links break when a part is cut off.";
  return e instanceof Error ? e.message : String(e);
}

/** What was opened, kept for the tab's session: a reload or Back doesn't lose a used-up link's content. */
export interface Opened {
  meta: ClipMeta;
  clip: Clip;
  /** Opening it used it up. */
  usedUp: boolean;
  /** Who sent it, as its preview said. */
  from?: string;
  /** Its big files were downloaded. */
  downloaded?: boolean;
}

/** Bigger ones aren't kept: the tab's storage holds about 5 MB. */
const KEEP_MAX = 2_000_000;
const KEY = "yacs.drop.";

/** `opened` as JSON, its bytes in base64; null if it's too big to keep. */
export function encodeOpened(opened: Opened): string | null {
  const json = JSON.stringify(opened, (_, value) =>
    value instanceof Uint8Array ? { $b64: btoa(Array.from(value, (b) => String.fromCharCode(b)).join("")) } : value,
  );
  return json.length <= KEEP_MAX ? json : null;
}

export function decodeOpened(json: string): Opened | null {
  try {
    return JSON.parse(json, (_, value) =>
      value && typeof value === "object" && typeof value.$b64 === "string"
        ? Uint8Array.from(atob(value.$b64), (c) => c.charCodeAt(0))
        : value,
    ) as Opened;
  } catch {
    return null;
  }
}

/** Keeps what was opened from the link with channel `channel`, for this tab. Best effort. */
export function keepOpened(channel: string, opened: Opened) {
  const json = encodeOpened(opened);
  if (json === null) return;
  try {
    sessionStorage.setItem(KEY + channel, json);
  } catch {
    // Full, or no storage here.
  }
}

export function keptOpened(channel: string): Opened | null {
  try {
    const json = sessionStorage.getItem(KEY + channel);
    return json === null ? null : decodeOpened(json);
  } catch {
    return null;
  }
}
