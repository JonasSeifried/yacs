import { type MouseEvent, type PointerEvent, useCallback, useEffect, useRef, useState } from "react";
import { type Decrypted, LiveUnsupported, WebClient } from "../platform/web";
import { type Stored, activeSpace, channelOf, sessionFor, updateSeen } from "../platform/stored";
import { hasNew, newestId } from "../shared/seen";
import type { ClipItem, ServerConfig } from "../shared/types";

/** "1": Android's "Share → YACS" sends at once instead of opening a draft. */
export const SEND_SHARED_KEY = "yacs.sendShared";
export const sendsShared = () => {
  try {
    return localStorage.getItem(SEND_SHARED_KEY) === "1";
  } catch {
    return false;
  }
};
/**
 * Opened as `/?send` (the app icon's "Paste & send"). Taken off the address
 * right away, so a reload doesn't send again, and only honored just after
 * launch: joining a space first and sending minutes later would surprise.
 */
let sendOnLaunch = new URLSearchParams(location.search).has("send");
if (sendOnLaunch) history.replaceState(null, "", location.pathname + location.hash);
export const SEND_ON_LAUNCH_MS = 10_000;

export function takeSendOnLaunch(): boolean {
  const take = sendOnLaunch && performance.now() < SEND_ON_LAUNCH_MS;
  sendOnLaunch = false;
  return take;
}

/** Holding a clip this long starts picking several. */
const LONG_PRESS_MS = 450;
const LIVE_RETRY_MIN_MS = 1_000;
const LIVE_RETRY_MAX_MS = 60_000;

/**
 * Keeps a live connection to the relay while the app is on screen, calling
 * `onChange` when the history changes. Phones suspend background pages
 * anyway, so it disconnects when hidden. The returned ref says whether it's
 * connected; polling covers the rest.
 */
export function useLiveUpdates(client: WebClient, onChange: () => void) {
  const connected = useRef(false);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;

  useEffect(() => {
    let stopped = false;
    let controller: AbortController | null = null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let retry = LIVE_RETRY_MIN_MS;

    const connect = async () => {
      clearTimeout(timer);
      if (stopped || controller || document.visibilityState !== "visible") return;
      const current = new AbortController();
      controller = current;
      const started = Date.now();
      let unsupported = false;
      try {
        await client.listen(
          current.signal,
          () => {
            connected.current = true;
            onChangeRef.current();
          },
          () => onChangeRef.current(),
        );
      } catch (e) {
        unsupported = e instanceof LiveUnsupported;
      } finally {
        connected.current = false;
        if (controller === current) controller = null;
      }
      // Old relays get polled; the next time the app is shown, it asks again.
      if (stopped || unsupported || current.signal.aborted) return;
      if (Date.now() - started > LIVE_RETRY_MAX_MS) retry = LIVE_RETRY_MIN_MS;
      timer = setTimeout(connect, retry);
      retry = Math.min(retry * 2, LIVE_RETRY_MAX_MS);
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        retry = LIVE_RETRY_MIN_MS;
        connect();
      } else {
        clearTimeout(timer);
        controller?.abort();
      }
    };

    connect();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      stopped = true;
      clearTimeout(timer);
      controller?.abort();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [client]);

  return connected;
}

/** A big upload or download in progress. */
export type Progress = { done: number; total: number; cancel: () => void };

/** An upload the user cancelled: not an error to show. */
export class Cancelled extends Error {}
export type Loaded =
  /** `done` of `total` bytes arrived, once the clip's bytes move. */
  | { state: "loading"; done?: number; total?: number }
  | { state: "ok"; clip: Decrypted }
  | { state: "gone" }
  | { state: "error"; message: string };
/** Calls `onPress` when a finger stays down (and still) long enough; mice and pens use clicks. */
export function useLongPress(onPress: () => void) {
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const start = useRef<{ x: number; y: number } | null>(null);
  /** A press fired: the click its release may bring is swallowed. */
  const fired = useRef(false);
  const cancel = () => {
    clearTimeout(timer.current);
    start.current = null;
  };
  useEffect(() => cancel, []);
  return {
    /** Whether this click ends a long press (then it's used up). */
    consumeClick: () => {
      const was = fired.current;
      fired.current = false;
      return was;
    },
    /** Any new touch or click on the card: a press that brought no click is done with. */
    reset: () => {
      fired.current = false;
    },
    handlers: {
      onPointerDown: (e: PointerEvent) => {
        if (e.pointerType !== "touch") return;
        start.current = { x: e.clientX, y: e.clientY };
        clearTimeout(timer.current);
        timer.current = setTimeout(() => {
          fired.current = true;
          start.current = null;
          navigator.vibrate?.(10);
          onPress();
        }, LONG_PRESS_MS);
      },
      onPointerMove: (e: PointerEvent) => {
        const s = start.current;
        if (s && Math.hypot(e.clientX - s.x, e.clientY - s.y) > 10) cancel();
      },
      onPointerUp: cancel,
      onPointerCancel: cancel,
      onContextMenu: (e: MouseEvent) => {
        // Android's own long-press menu can come first: holding picks instead.
        if (!start.current && !fired.current) return;
        e.preventDefault();
        if (!fired.current) {
          clearTimeout(timer.current);
          start.current = null;
          fired.current = true;
          onPress();
        }
      },
    },
  };
}

/** Uploads and downloads running now; the app doesn't reload itself during one. */
let transfers = 0;

/**
 * For a transfer while `active`: counts it, and keeps the screen on, since
 * phones pause pages whose screen turns off.
 */
export function useTransfer(active: boolean) {
  useEffect(() => {
    if (!active) return;
    transfers++;
    return () => {
      transfers--;
    };
  }, [active]);
  useEffect(() => {
    if (!active || !("wakeLock" in navigator)) return;
    let lock: WakeLockSentinel | null = null;
    let stopped = false;
    const acquire = async () => {
      if (stopped || document.visibilityState !== "visible") return;
      try {
        lock = await navigator.wakeLock.request("screen");
      } catch {
        // Not allowed right now; the transfer goes on regardless.
      }
    };
    acquire();
    // The lock goes when the page is hidden; take it again on return.
    document.addEventListener("visibilitychange", acquire);
    return () => {
      stopped = true;
      document.removeEventListener("visibilitychange", acquire);
      lock?.release().catch(() => {});
    };
  }, [active]);
}

/**
 * Whether the relay runs another version than this page: the phone kept an
 * old copy of the app (a home screen app can stay open for days), which may
 * not read newer clips. Reloads by itself once per version when `idle` and
 * on screen; otherwise the page offers a Reload button.
 */
export function useOutdated(config: ServerConfig | null, idle: boolean): boolean {
  const relay = config?.version;
  const outdated = relay !== undefined && relay !== __APP_VERSION__;
  useEffect(() => {
    if (!outdated || !idle || import.meta.env.DEV) return;
    const key = "yacs.reloadedFor";
    const reload = () => {
      if (document.visibilityState !== "visible" || transfers > 0) return;
      try {
        // Once: if the reload didn't help (a cache in the way), don't loop.
        if (sessionStorage.getItem(key) === relay) return;
        sessionStorage.setItem(key, relay);
      } catch {
        return;
      }
      location.reload();
    };
    reload();
    document.addEventListener("visibilitychange", reload);
    return () => document.removeEventListener("visibilitychange", reload);
  }, [outdated, idle, relay]);
  return outdated;
}

/** Roughly what a clip's items weigh on the wire. */
export function itemBytes(items: ClipItem[]): number {
  return items.reduce((sum, item) => {
    if ("Image" in item) return sum + item.Image.data.length;
    if ("File" in item) return sum + item.File.data.length;
    if ("Text" in item) return sum + item.Text.length;
    return sum;
  }, 0);
}

export function useObjectUrl(blob: Blob | null) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    if (!blob) return setUrl(null);
    const next = URL.createObjectURL(blob);
    setUrl(next);
    return () => URL.revokeObjectURL(next);
  }, [blob]);
  return url;
}

export function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** A delete waits this long for Undo before it goes to the relay (for every device). */
export const UNDO_MS = 5000;

/**
 * Clips deleted here but not yet on the relay: hidden at once, sent after
 * `UNDO_MS` unless undone. A phone may freeze a page in the background, so
 * they're sent right away when the page hides (and on `pagehide`, for
 * browsers that close a page without hiding it first), and when Home goes,
 * e.g. for another space.
 */
export function usePendingDeletes(handlers: {
  send(id: string): Promise<void>;
  /** Too late for Undo now. */
  committing(id: string): void;
  deleted(id: string): void;
  failed(error: unknown): void;
}) {
  const [deleting, setDeleting] = useState<string[]>([]);
  const pending = useRef(new Map<string, ReturnType<typeof setTimeout>>());
  const on = useRef(handlers);
  on.current = handlers;

  const commit = useCallback(async (id: string) => {
    if (!pending.current.has(id)) return;
    clearTimeout(pending.current.get(id));
    pending.current.delete(id);
    on.current.committing(id);
    try {
      await on.current.send(id);
      on.current.deleted(id);
    } catch (e) {
      on.current.failed(e);
    } finally {
      setDeleting((d) => d.filter((x) => x !== id)); // back in the list if it failed
    }
  }, []);

  const schedule = useCallback(
    (ids: string[]) => {
      setDeleting((d) => [...d, ...ids]);
      for (const id of ids) pending.current.set(id, setTimeout(() => commit(id), UNDO_MS));
    },
    [commit],
  );

  const undo = useCallback((ids: string[]) => {
    for (const id of ids) {
      clearTimeout(pending.current.get(id));
      pending.current.delete(id);
    }
    setDeleting((d) => d.filter((x) => !ids.includes(x)));
  }, []);

  useEffect(() => {
    const flush = () => [...pending.current.keys()].forEach(commit);
    const onHidden = () => document.visibilityState === "hidden" && flush();
    document.addEventListener("visibilitychange", onHidden);
    window.addEventListener("pagehide", flush);
    return () => {
      document.removeEventListener("visibilitychange", onHidden);
      window.removeEventListener("pagehide", flush);
      flush();
    };
  }, [commit]);

  return { deleting, schedule, undo };
}

/** How often spaces not shown are looked at for new clips, while the app is visible. */
const OTHER_SPACES_MS = 60_000;

/**
 * The spaces not shown that have clips newer than the last ones seen there
 * (by channel id), for the picker's dots. Looked at when the app opens or
 * comes back, and every minute while it's visible; only with two spaces or
 * more. A space that can't be reached shows no dot.
 */
export function useOtherSpaces(stored: Stored): string[] {
  const [dots, setDots] = useState<string[]>([]);
  const latest = useRef(stored);
  latest.current = stored;
  const shown = activeSpace(stored);
  const others = stored.spaces.filter((s) => s !== shown);
  const key = `${others.map((s) => s.secret).join(" ")} ${stored.token ?? ""}`;

  useEffect(() => {
    const spaces = latest.current.spaces.filter((s) => s !== activeSpace(latest.current));
    if (!spaces.length) {
      setDots([]);
      return;
    }
    const clients = spaces.map((s) => ({ channel: channelOf(s.secret), client: new WebClient(sessionFor(latest.current, s)) }));
    let cancelled = false;
    const look = async () => {
      if (document.visibilityState !== "visible") return;
      const found = await Promise.all(
        clients.map(async ({ channel, client }) => {
          try {
            return { channel, newest: newestId((await client.list()).map((m) => m.id)) };
          } catch {
            return null;
          }
        }),
      );
      if (cancelled) return;
      const next: string[] = [];
      updateSeen(latest.current, (seen) => {
        for (const space of found) {
          if (!space) continue;
          const { dot, seen: baseline } = hasNew(space.newest, seen[space.channel]);
          if (baseline !== undefined) seen[space.channel] = baseline;
          if (dot) next.push(space.channel);
        }
      });
      setDots(next);
    };
    look();
    const timer = setInterval(look, OTHER_SPACES_MS);
    const onVisible = () => document.visibilityState === "visible" && look();
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      cancelled = true;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [key]);

  return dots;
}
