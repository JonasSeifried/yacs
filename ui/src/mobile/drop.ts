// What the page for a share link (`#drop=v1.…`) says, apart from React.

import { formatSize } from "../shared/time";
import type { ClipMeta } from "../shared/types";

/** "2.3 MB · works until 14:05" (a later day adds it: "until Fri 14:05", "until 24 Dec, 14:05"). */
export function dropSummary(meta: ClipMeta, now: number, locale?: string, timeZone?: string): string {
  return `${formatSize(meta.size)} · works until ${untilText(meta.expires_at_ms, now, locale, timeZone)}`;
}

export function untilText(at: number, now: number, locale?: string, timeZone?: string): string {
  const time: Intl.DateTimeFormatOptions = { hour: "2-digit", minute: "2-digit", timeZone };
  const day = (ms: number) => new Date(ms).toLocaleDateString("en-CA", { timeZone });
  if (day(at) === day(now)) return new Date(at).toLocaleTimeString(locale, time);
  const soon = at - now < 6 * 86_400_000;
  const date: Intl.DateTimeFormatOptions = soon ? { weekday: "short" } : { day: "numeric", month: "short" };
  return new Date(at).toLocaleString(locale, { ...date, ...time });
}

/** A failed request for a share link, readable: the relay says why it's gone (410). */
export function dropError(e: unknown): string {
  const status = (e as { status?: number } | null)?.status;
  if (status === 404) return "This link doesn't exist. Check that you have all of it: links break when a part is cut off.";
  return e instanceof Error ? e.message : String(e);
}
