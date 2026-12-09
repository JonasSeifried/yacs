import { TTL_OPTIONS, formatDuration, formatSize } from "./time";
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
  if (!limits || limits.plan !== "free") return null;
  const parts = [
    limits.max_clip_bytes !== undefined && `clips up to ${formatSize(limits.max_clip_bytes)}`,
    `kept up to ${formatDuration(limits.max_ttl_secs * 1000)}`,
    limits.daily_transfer_bytes !== undefined && `${formatSize(limits.daily_transfer_bytes)} a day`,
  ].filter(Boolean);
  return parts.join(", ");
}

/** A link's default expiry: a day, or less where the plan allows less. */
export const LINK_TTL_SECS = 24 * 60 * 60;
const LINK_DOWNLOADS = [1, 2, 3, 5, 10];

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
  const ttls = TTL_OPTIONS.filter((o) => o.secs <= drops.max_ttl_secs);
  if (!ttls.some((o) => o.secs === drops.max_ttl_secs)) {
    ttls.push({ secs: drops.max_ttl_secs, label: formatDuration(drops.max_ttl_secs * 1000) });
  }
  return {
    limits: drops,
    downloads,
    ttls,
    defaultDownloads: 1,
    defaultTtlSecs: Math.min(LINK_TTL_SECS, drops.max_ttl_secs),
  };
}

/** "downloaded once within 1 d" — what a link allows. */
export function linkTerms(downloads: number, ttlMs: number): string {
  return `can be downloaded ${downloadTimes(downloads)} within ${formatDuration(ttlMs)}`;
}

/** "once", "twice", "3 times". */
export function downloadTimes(downloads: number): string {
  return downloads === 1 ? "once" : downloads === 2 ? "twice" : `${downloads} times`;
}

/** "2 of 3 downloads left · 1.2 MB · ends in 5 h", or "uploading" before its clip is in. */
export function linkDetail(link: Pick<LinkView, "size" | "downloads" | "downloaded" | "expiresAtMs">, now: number): string {
  const left = Math.max(0, link.downloads - link.downloaded);
  const parts = [
    link.downloads === 1 ? (left ? "1 download left" : "used up") : `${left} of ${link.downloads} downloads left`,
    link.size === null ? "uploading" : formatSize(link.size),
    `ends in ${formatDuration(link.expiresAtMs - now)}`,
  ];
  return parts.join(" · ");
}
