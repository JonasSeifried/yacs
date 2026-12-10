/** Durations and sizes for list rows: "2 min", "3 h", "85 B", "4.7 GB". */

export const TTL_OPTIONS = [
  { secs: 5 * 60, label: "5 minutes" },
  { secs: 15 * 60, label: "15 minutes" },
  { secs: 60 * 60, label: "1 hour" },
  { secs: 8 * 60 * 60, label: "8 hours" },
  { secs: 24 * 60 * 60, label: "24 hours" },
  { secs: 7 * 24 * 60 * 60, label: "7 days" },
];

/** Options the server accepts. Before the server is known, assume its default max (24 h). */
export function ttlOptions(maxTtlSecs = 24 * 60 * 60) {
  return TTL_OPTIONS.filter((o) => o.secs <= maxTtlSecs);
}

/**
 * Options for an expiry dropdown. A saved value that isn't a preset (or is
 * above the server's max, which the server clamps) is kept as its own entry
 * rather than silently changed.
 */
export function ttlChoices(current: number, maxTtlSecs?: number) {
  const options = ttlOptions(maxTtlSecs);
  if (!options.some((o) => o.secs === current)) {
    options.push({ secs: current, label: formatDuration(current * 1000) });
    options.sort((a, b) => a.secs - b.secs);
  }
  return options;
}

export function formatDuration(ms: number): string {
  const secs = Math.max(0, Math.round(ms / 1000));
  if (secs < 60) return `${secs} s`;
  if (secs < 3600) return `${Math.floor(secs / 60)} min`;
  if (secs < 86_400) return `${Math.floor(secs / 3600)} h`;
  return `${Math.floor(secs / 86_400)} d`;
}

export function formatSize(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`;
  if (bytes < 1_000_000) return `${(bytes / 1000).toFixed(1)} KB`;
  if (bytes < 1_000_000_000) return `${(bytes / 1_000_000).toFixed(1)} MB`;
  return `${(bytes / 1_000_000_000).toFixed(1)} GB`;
}

/**
 * When something happens, as people say it, in the reader's locale:
 * "today 11:49 PM", "tomorrow 11:49 PM", "Thu 12 Dec, 11:49 PM".
 */
export function formatWhen(at: number, now: number, locale?: string, timeZone?: string): string {
  const time = new Date(at).toLocaleTimeString(locale, { timeStyle: "short", timeZone });
  const day = (ms: number) => new Date(ms).toLocaleDateString("en-CA", { timeZone });
  const days = Math.round((Date.parse(day(at)) - Date.parse(day(now))) / 86_400_000);
  if (days === 0) return `today ${time}`;
  if (days === 1) return `tomorrow ${time}`;
  if (days === -1) return `yesterday ${time}`;
  const date = new Date(at).toLocaleDateString(locale, { weekday: "short", day: "numeric", month: "short", timeZone });
  return `${date}, ${time}`;
}

/** Just the time of day, in the reader's locale: "2:14 PM". */
export function formatTime(at: number, locale?: string, timeZone?: string): string {
  return new Date(at).toLocaleTimeString(locale, { timeStyle: "short", timeZone });
}

/** How long is left, roughly: "5 min", "5 h", "3 days"; never "1 d". */
export function formatLeft(ms: number): string {
  const min = 60_000;
  const hour = 60 * min;
  if (ms < min) return "less than a minute";
  if (ms < hour) return `${Math.floor(ms / min)} min`;
  // Up to two days in hours: "a day" would say 24 h or 47 h alike.
  if (ms < 48 * hour) return `${Math.ceil(ms / hour)} h`;
  return `${Math.floor(ms / (24 * hour))} days`;
}
