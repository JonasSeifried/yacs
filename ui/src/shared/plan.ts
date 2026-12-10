import { TTL_OPTIONS, formatDuration, formatLeft, formatSize, formatWhen } from "./time";
import type { DropLimits, LinkView, ServerConfig, SpaceLimits } from "./types";

/** The relay YACS's author runs, free for anyone (`yacs_client::PUBLIC_RELAY`). */
export const PUBLIC_RELAY = "https://yacs-relay.jonasseifried.com";

export function isPublicRelay(url: string): boolean {
  return url.trim().replace(/\/+$/, "") === PUBLIC_RELAY;
}

/** Longest TTL the space takes: its plan's, or the relay's before 0.5.0. */
export function maxTtlSecs(config: ServerConfig | null, limits: SpaceLimits | null): number | undefined {
  return limits?.max_ttl_secs ?? config?.max_ttl_secs;
}

/** "clips up to 10.0 MB, kept up to 1 h, 500.0 MB a day", or null without limits worth saying. */
export function describeLimits(limits: SpaceLimits | null): string | null {
  if (!limits || (limits.plan !== "free" && limits.plan !== "premium")) return null;
  const parts = [
    limits.max_clip_bytes !== undefined && `clips up to ${formatSize(limits.max_clip_bytes)}`,
    `kept up to ${formatDuration(limits.max_ttl_secs * 1000)}`,
    limits.daily_transfer_bytes !== undefined && `${formatSize(limits.daily_transfer_bytes)} a day`,
  ].filter(Boolean);
  return parts.join(", ");
}

/** Below a space's name in Settings: "Free plan: clips up to …", or null without a plan worth saying. */
export function planLine(limits: SpaceLimits | null): string | null {
  const described = describeLimits(limits);
  if (!described) return null;
  return limits!.plan === "premium" ? `Premium: ${described}, for everyone in this space.` : `Free plan: ${described}.`;
}

/** A premium key, as pasted: what's wrong with it, or null if it looks right (`yacs_core::is_premium_key`). */
export function premiumKeyProblem(key: string): string | null {
  if (!key.trim()) return "Paste the premium key first.";
  if (!key.trim().startsWith(PREMIUM_KEY_PREFIX)) return `That isn't a premium key; one starts with ${PREMIUM_KEY_PREFIX}.`;
  return null;
}

/** `yacs_core::PREMIUM_KEY_PREFIX`. */
export const PREMIUM_KEY_PREFIX = "yacs_acct_";

/** Asked when a premium key is pasted where the relay's account key goes. */
export const PREMIUM_KEY_IS_NO_ACCOUNT_KEY =
  "That's a premium key, not the relay's account key. Leave the account key empty, start the space, then use the key in its Settings: Upgrade to Premium…";

/** A link's default expiry: a day, or less where the plan allows less. */
export const LINK_TTL_SECS = 24 * 60 * 60;
// No "once": a download count is a soft limit (a lost last piece can be
// fetched again for 10 minutes), so the apps don't promise a single open.
const LINK_DOWNLOADS = [2, 3, 5, 10];

/** What "Send as link" offers, with its defaults; null when the space makes no links. */
export interface DropChoices {
  limits: DropLimits;
  downloads: number[];
  ttls: { secs: number; label: string }[];
  defaultDownloads: number;
  defaultTtlSecs: number;
}

export function dropChoices(limits: SpaceLimits | null): DropChoices | null {
  const drops = limits?.drops;
  if (!drops) return null;
  const max = Math.max(1, drops.max_downloads);
  const downloads = LINK_DOWNLOADS.filter((n) => n <= max);
  if (!downloads.includes(max)) downloads.push(max);
  downloads.sort((a, b) => a - b);
  const ttls = TTL_OPTIONS.filter((o) => o.secs <= drops.max_ttl_secs);
  if (!ttls.some((o) => o.secs === drops.max_ttl_secs)) {
    ttls.push({ secs: drops.max_ttl_secs, label: formatDuration(drops.max_ttl_secs * 1000) });
  }
  return {
    limits: drops,
    downloads,
    ttls,
    defaultDownloads: downloads[0],
    defaultTtlSecs: Math.min(LINK_TTL_SECS, drops.max_ttl_secs),
  };
}

/** What a link is called where its note says nothing (made elsewhere, say). */
export const UNNAMED_LINK = "Unnamed link";

/** Asked before a link is stopped, everywhere. */
export const STOP_LINK_QUESTION = "Stop this link? Anyone who hasn't opened it yet won't be able to.";

/** What every app says when a space may not make links (`yacs_client::LINKS_UNAVAILABLE`). */
export const LINKS_UNAVAILABLE =
  "Links aren't available in this space yet. On the free relay, premium spaces can create them (Settings: Upgrade to Premium…).";

/** The relay's reason (403) when the space's plan makes no links (`yacs_core::api::NO_DROPS_ON_PLAN`). */
export const NO_DROPS_ON_PLAN = "links aren't available on this plan";

/** "can be opened once, until today 11:49 PM (for another 5 h)" — what a link allows. */
export function linkTerms(downloads: number, expiresAtMs: number, now: number, locale?: string, timeZone?: string): string {
  return `can be opened ${downloadTimes(downloads)}, until ${formatWhen(expiresAtMs, now, locale, timeZone)} (for another ${formatLeft(expiresAtMs - now)})`;
}

/** "once", "twice", "3 times". */
export function downloadTimes(downloads: number): string {
  return downloads === 1 ? "once" : downloads === 2 ? "twice" : `${downloads} times`;
}

/**
 * "2 of 3 opens left · 1.2 MB · until today 11:49 PM" (no size where its
 * note doesn't say), "uploading" before its clip is in, or "Opened
 * yesterday 11:49 PM" once it's used up ("Used up", if it ran out of bytes
 * before every open finished).
 */
export function linkDetail(
  link: Pick<LinkView, "uploaded" | "size" | "downloads" | "downloaded" | "expiresAtMs" | "usedUpAtMs">,
  now: number,
  locale?: string,
  timeZone?: string,
): string {
  if (link.usedUpAtMs !== null) {
    const what = link.downloaded >= link.downloads ? "Opened" : "Used up";
    return `${what} ${formatWhen(link.usedUpAtMs, now, locale, timeZone)}`;
  }
  const left = Math.max(0, link.downloads - link.downloaded);
  const parts = [
    link.downloads === 1 ? "not opened yet" : `${left} of ${link.downloads} opens left`,
    !link.uploaded ? "uploading" : link.size !== null && formatSize(link.size),
    `until ${formatWhen(link.expiresAtMs, now, locale, timeZone)}`,
  ];
  return parts.filter(Boolean).join(" · ");
}
