// The dots on spaces with new clips (desktop `settings::has_new`, PWA
// `useOtherSpaces`): by space, the newest clip id listed while it was shown.
// Clip ids are ULIDs, so newer ones sort later.

/**
 * Whether a space not shown has clips newer than what was seen there, and
 * what `seen` becomes: a space looked at for the first time records what's
 * there, so joining one doesn't light up its dot.
 */
export function hasNew(newest: string | null, seen: string | undefined): { dot: boolean; seen?: string } {
  if (seen === undefined) return { dot: false, seen: newest ?? "" };
  return { dot: newest !== null && newest > seen };
}

/** `seen` after the shown space listed `newest`: never backwards; undefined when unchanged. */
export function seenAfterShowing(newest: string | null, seen: string | undefined): string | undefined {
  if (newest === null) return seen === undefined ? "" : undefined;
  return seen === undefined || newest > seen ? newest : undefined;
}

/** The newest of the ids, or null without any. */
export function newestId(ids: string[]): string | null {
  return ids.reduce<string | null>((a, b) => (a === null || b > a ? b : a), null);
}
