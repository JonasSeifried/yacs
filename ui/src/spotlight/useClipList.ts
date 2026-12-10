import { useCallback, useRef, useState } from "react";
import { platform } from "../platform";
import { EAGER_CONCURRENCY, loadsEagerly, runLimited } from "../shared/async";
import type { ClipMeta, ClipView } from "../shared/types";

/** A failed refresh keeps the clips it had, with `error` set, instead of hiding them. */
export type List =
  | { state: "loading" }
  | { state: "ok"; clips: ClipMeta[]; error?: string }
  | { state: "error"; message: string };
export type Loaded = { state: "loading" } | { state: "ok"; clip: ClipView } | { state: "gone" } | { state: "error"; message: string };

/** A list request: for which space, and how many were made before it. */
export interface ListRequest {
  space: string;
  seq: number;
}

/**
 * Whether a list that just came back may replace what's shown: only for the
 * space shown now, and only if no later request was applied already (replies
 * can come back out of order).
 */
export function acceptList(applied: { space: string | null; seq: number }, incoming: ListRequest): boolean {
  return incoming.space === applied.space && incoming.seq > applied.seq;
}

/**
 * The clips of the space shown (`show`), as the relay lists them, and their
 * decrypted contents as they load. Replies for another space, or older than
 * what's shown, are dropped. `onListed` hears every list that's applied, with its space.
 */
export function useClipList(onListed: (clips: ClipMeta[], space: string) => void) {
  const [list, setList] = useState<List>({ state: "loading" });
  const [loaded, setLoaded] = useState<Record<string, Loaded>>({});
  const [now, setNow] = useState(Date.now());
  const requested = useRef(new Set<string>());
  /** The space shown, which every request names. */
  const shown = useRef<string | null>(null);
  const seq = useRef(0);
  const applied = useRef(0);
  const listed = useRef(onListed);
  listed.current = onListed;

  /** Shows another space: what was listed for the last one goes. */
  const show = useCallback((space: string | null) => {
    if (shown.current === space) return;
    shown.current = space;
    requested.current.clear();
    setList({ state: "loading" });
    setLoaded({});
  }, []);

  const load = useCallback(async (id: string) => {
    const space = shown.current;
    if (!space || requested.current.has(id)) return;
    requested.current.add(id);
    setLoaded((l) => ({ ...l, [id]: { state: "loading" } }));
    let result: Loaded;
    try {
      const clip = await platform.getClip(space, id);
      result = clip ? { state: "ok", clip } : { state: "gone" };
    } catch (e) {
      requested.current.delete(id); // retry on the next refresh
      result = { state: "error", message: String(e) };
    }
    if (shown.current !== space) return;
    setLoaded((l) => ({ ...l, [id]: result }));
  }, []);

  const reloadList = useCallback(async () => {
    const space = shown.current;
    if (!space) return;
    const request = { space, seq: ++seq.current };
    setNow(Date.now());
    try {
      const { space: from, clips, eager } = await platform.listClips(space);
      if (!acceptList({ space: shown.current, seq: applied.current }, { ...request, space: from })) return;
      applied.current = request.seq;
      setList({ state: "ok", clips });
      listed.current(clips, space);
      const ids = new Set(clips.map((c) => c.id));
      for (const id of requested.current) if (!ids.has(id)) requested.current.delete(id);
      setLoaded((l) => Object.fromEntries(Object.entries(l).filter(([id]) => ids.has(id))));
      if (clips[0]) load(clips[0].id);
      runLimited(
        clips.filter((c) => loadsEagerly(c) || eager?.includes(c.id)).map((c) => () => load(c.id)),
        EAGER_CONCURRENCY,
      );
    } catch (e) {
      if (!acceptList({ space: shown.current, seq: applied.current }, request)) return;
      const message = String(e);
      setList((l) => (l.state === "ok" ? { ...l, error: message } : { state: "error", message }));
    }
  }, [load]);

  /** A clip this computer just sent: at the top, loaded already. */
  const addSent = useCallback((clip: ClipView) => {
    const id = clip.meta.id;
    requested.current.add(id);
    setLoaded((l) => ({ ...l, [id]: { state: "ok", clip } }));
    setList((l) => ({ state: "ok", clips: [clip.meta, ...(l.state === "ok" ? l.clips : [])] }));
  }, []);

  const drop = useCallback((id: string) => {
    setList((l) => (l.state === "ok" ? { ...l, clips: l.clips.filter((c) => c.id !== id) } : l));
  }, []);

  return { list, loaded, now, shown, show, load, reloadList, addSent, drop };
}
