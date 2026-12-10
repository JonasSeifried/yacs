// Picking several clips, and which clips this device copied (and when), so
// the list can mark them. Marks last while the relay lists the clip.

const KEY = "yacs.copied";

/** A space's marks: clip id → when this device copied it. */
export type Copied = Record<string, number>;
/**
 * Every space's marks, by space (the desktop's space id, the phone's channel
 * id): listing one space prunes only its own.
 */
export type CopiedMarks = Record<string, Copied>;

export function loadCopied(): CopiedMarks {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    if (!parsed || typeof parsed !== "object") return {};
    // Before spaces had their own, marks were one map of clip ids: dropped.
    return Object.fromEntries(Object.entries(parsed).filter(([, v]) => v && typeof v === "object")) as CopiedMarks;
  } catch {
    return {};
  }
}

export function saveCopied(copied: CopiedMarks) {
  try {
    localStorage.setItem(KEY, JSON.stringify(copied));
  } catch {
    // Not remembered past this session; the marks still show.
  }
}

/** `copied` with `ids` in `space` marked at `now`. */
export function markCopied(copied: CopiedMarks, space: string, ids: string[], now: number): CopiedMarks {
  return { ...copied, [space]: { ...copied[space], ...Object.fromEntries(ids.map((id) => [id, now])) } };
}

/** Only clips `space` still lists: the rest expired or were deleted. Other spaces keep theirs. */
export function pruneCopied(copied: CopiedMarks, space: string, listed: string[]): CopiedMarks {
  const keep = new Set(listed);
  const kept = Object.entries(copied[space] ?? {}).filter(([id]) => keep.has(id));
  const { [space]: _, ...others } = copied;
  return kept.length ? { ...others, [space]: Object.fromEntries(kept) } : others;
}

/**
 * The clips picked after a click: ⌘/Ctrl toggles one, Shift adds the range
 * from `anchor`, a plain click picks just that one. In click order.
 */
export function pickAfterClick(
  picked: string[],
  order: string[],
  anchor: string | null,
  id: string,
  how: "toggle" | "range" | "only",
): string[] {
  if (how === "only") return [id];
  // Picking a second clip keeps the one that was selected.
  const base = picked.length > 0 ? picked : anchor && anchor !== id ? [anchor] : [];
  if (how === "toggle") return base.includes(id) ? base.filter((x) => x !== id) : [...base, id];
  const from = anchor ? order.indexOf(anchor) : -1;
  const to = order.indexOf(id);
  if (from < 0 || to < 0) return [...base.filter((x) => x !== id), id];
  const range = order.slice(Math.min(from, to), Math.max(from, to) + 1);
  if (from > to) range.reverse();
  return [...base.filter((x) => !range.includes(x)), ...range];
}

/** Texts a line apart, as the desktop app joins them (`clipboard::combine`). */
export function joinTexts(texts: string[]): string {
  let joined = "";
  for (const text of texts) {
    if (joined && !joined.endsWith("\n")) joined += "\n";
    joined += text;
  }
  return joined;
}

/**
 * Shift+arrow from `from` to `to`: picks `to`, or, going straight back over
 * the last pick, unpicks `from`. Moving onto a clip picked earlier keeps
 * every pick.
 */
export function stepPick(picked: string[], from: string, to: string): string[] {
  const base = picked.length > 0 ? picked : [from];
  if (base.at(-1) === from && base.at(-2) === to) return base.slice(0, -1);
  return base.includes(to) ? base : [...base, to];
}
