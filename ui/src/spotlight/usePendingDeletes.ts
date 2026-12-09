import { useCallback, useEffect, useRef, useState } from "react";
import { platform } from "../platform";
import { onFocusLeft } from "./focus";

/** A delete waits this long for ⌘Z before it goes to the relay (for every device). */
export const UNDO_MS = 5000;

interface Handlers {
  /** Too late for ⌘Z now. */
  committing(id: string): void;
  deleted(id: string): void;
  failed(error: unknown): void;
}

/**
 * Clips deleted here but not yet on the relay: hidden at once, sent after
 * `UNDO_MS` unless undone, and sent right away once Spotlight hides (a click
 * into the HTML preview doesn't count, see `onFocusLeft`) or `flush` is
 * called, e.g. before switching spaces. Each goes to the space it was
 * deleted in.
 */
export function usePendingDeletes(handlers: Handlers) {
  const [deleting, setDeleting] = useState<string[]>([]);
  const pending = useRef(new Map<string, { space: string; timer: ReturnType<typeof setTimeout> }>());
  const on = useRef(handlers);
  on.current = handlers;

  const commit = useCallback(async (id: string) => {
    const space = pending.current.get(id)?.space;
    clearTimeout(pending.current.get(id)?.timer);
    pending.current.delete(id);
    if (!space) return;
    on.current.committing(id);
    try {
      await platform.deleteClip(space, id);
      on.current.deleted(id);
    } catch (e) {
      on.current.failed(e);
    } finally {
      setDeleting((d) => d.filter((x) => x !== id)); // back in the list if it failed
    }
  }, []);

  const schedule = useCallback(
    (space: string, ids: string[]) => {
      setDeleting((d) => [...d, ...ids]);
      for (const id of ids) pending.current.set(id, { space, timer: setTimeout(() => commit(id), UNDO_MS) });
    },
    [commit],
  );

  const undo = useCallback((ids: string[]) => {
    for (const id of ids) {
      clearTimeout(pending.current.get(id)?.timer);
      pending.current.delete(id);
    }
    setDeleting((d) => d.filter((x) => !ids.includes(x)));
  }, []);

  const flush = useCallback(() => [...pending.current.keys()].forEach(commit), [commit]);

  // Undo only lasts while Spotlight is open: hiding sends pending deletes now.
  useEffect(() => {
    const onHidden = () => document.visibilityState === "hidden" && flush();
    const stop = onFocusLeft(flush);
    document.addEventListener("visibilitychange", onHidden);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onHidden);
    };
  }, [flush]);

  return { deleting, schedule, undo, flush };
}
