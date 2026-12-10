import type { Os, SpaceStatus } from "../shared/types";

/** Spaces shown as tabs; the rest go in "More". */
export const MAX_TABS = 4;

/**
 * The space ⌘1–⌘9 (Ctrl off a Mac) picks, by its place in the list, or null
 * if the key isn't one of those or there's no such space. Works with any
 * keyboard layout: the digit row counts, not the character it types.
 */
export function shortcutSpace(
  e: Pick<KeyboardEvent, "key" | "code" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">,
  os: Os,
  spaces: Pick<SpaceStatus, "id">[],
): string | null {
  const mod = os === "macos" ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (!mod || e.altKey || e.shiftKey) return null;
  const digit = /^Digit([1-9])$/.exec(e.code)?.[1] ?? (/^[1-9]$/.test(e.key) ? e.key : null);
  if (!digit) return null;
  return spaces[Number(digit) - 1]?.id ?? null;
}

/**
 * The space Ctrl+Tab (next) or Ctrl+Shift+Tab (previous) moves to from
 * `active`, round the list, as in browsers; on a Mac also ⌘⇧] and ⌘⇧[.
 * Null for other keys or with fewer than two spaces.
 */
export function cycleSpace(
  e: Pick<KeyboardEvent, "key" | "code" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">,
  os: Os,
  spaces: Pick<SpaceStatus, "id">[],
  active: string | null,
): string | null {
  if (spaces.length < 2 || e.altKey) return null;
  let step = 0;
  if (e.key === "Tab" && e.ctrlKey && !e.metaKey) step = e.shiftKey ? -1 : 1;
  else if (os === "macos" && e.metaKey && e.shiftKey && !e.ctrlKey && e.code === "BracketRight") step = 1;
  else if (os === "macos" && e.metaKey && e.shiftKey && !e.ctrlKey && e.code === "BracketLeft") step = -1;
  if (!step) return null;
  const at = Math.max(0, spaces.findIndex((s) => s.id === active));
  return spaces[(at + step + spaces.length) % spaces.length].id;
}

/**
 * The first `max` spaces as tabs and the rest behind "More", each with its
 * place in the list (for ⌘1–⌘9). Exactly `max + 1` spaces need no "More":
 * the last one takes its place.
 */
export function tabsWithOverflow<T>(spaces: T[], max = MAX_TABS): { tabs: { space: T; n: number }[]; more: { space: T; n: number }[] } {
  const all = spaces.map((space, i) => ({ space, n: i + 1 }));
  if (all.length <= max + 1) return { tabs: all, more: [] };
  return { tabs: all.slice(0, max), more: all.slice(max) };
}
