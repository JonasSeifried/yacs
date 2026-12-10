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
 * The time of day in English, like the rest of the UI, but on the reader's
 * clock: 12 or 24 hours as their `locale` has it. "11:49 PM", "23:49".
 */
function timeOfDay(at: number, locale?: string, timeZone?: string): string {
  const { hourCycle } = new Intl.DateTimeFormat(locale, { hour: "numeric" }).resolvedOptions();
  const h12 = hourCycle === "h11" || hourCycle === "h12";
  return new Date(at).toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit", hour12: h12, hourCycle: h12 ? "h12" : "h23", timeZone });
}

/**
 * When something happens, as people say it: "today 11:49 PM", "tomorrow
 * 11:49 PM", "Thu 12 Dec, 11:49 PM" (or 23:49 where the reader's `locale`
 * has a 24-hour clock); days and months in English, like the UI.
 */
export function formatWhen(at: number, now: number, locale?: string, timeZone?: string): string {
  const time = timeOfDay(at, locale, timeZone);
  const day = (ms: number) => new Date(ms).toLocaleDateString("en-CA", { timeZone });
  const days = Math.round((Date.parse(day(at)) - Date.parse(day(now))) / 86_400_000);
  if (days === 0) return `today ${time}`;
  if (days === 1) return `tomorrow ${time}`;
  if (days === -1) return `yesterday ${time}`;
  const date = new Date(at).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short", timeZone });
  return `${date.replace(",", "")}, ${time}`;
}

/** Just the time of day, like `formatWhen`'s: "2:14 PM", "14:14". */
export function formatTime(at: number, locale?: string, timeZone?: string): string {
  return timeOfDay(at, locale, timeZone);
}

/**
 * How long is left, never more than there is (but to the nearest minute,
 * so a day just made is 24 h): "5 min", "1 h 10 min", "23 h", "3 days";
 * never "1 d". Like the CLI's `human_left`.
 */
export function formatLeft(ms: number): string {
  if (ms < 60_000) return "less than a minute";
  const min = Math.round(ms / 60_000);
  const hours = Math.floor(min / 60);
  if (min < 60) return `${min} min`;
  // Minutes only while they matter.
  if (min < 600 && min % 60 !== 0) return `${hours} h ${min % 60} min`;
  // Up to two days in hours: "a day" would say 24 h or 47 h alike.
  if (min < 48 * 60) return `${hours} h`;
  return `${Math.floor(min / (24 * 60))} days`;
}
