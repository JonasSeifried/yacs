import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type Decrypted, WebClient, forgetDownloads } from "../platform/web";
import { type Session, type Stored, activeSpace, channelOf, notAlone, showSpace, updateSeen } from "../platform/stored";
import { newestId, seenAfterShowing } from "../shared/seen";
import { EAGER_BYTES, EAGER_CONCURRENCY, loadsEagerly, runLimited } from "../shared/async";
import { throttled } from "../shared/progress";
import { type CopiedMarks, joinTexts, loadCopied, markCopied, pickAfterClick, pruneCopied, saveCopied } from "../shared/picks";
import { LINKS_UNAVAILABLE, dropChoices, maxTtlSecs } from "../shared/plan";
import { inlineFileLimit } from "../shared/stream";
import { guessOs } from "../shared/hotkey";
import { formatDuration, ttlChoices } from "../shared/time";
import { clipTitle } from "../shared/clip";
import type { Clip, ClipItem, ClipMeta, ServerConfig, SpaceLimits } from "../shared/types";
import { copyClip, fileItems, pick } from "./clipboard";
import { systemShowsCopied } from "./link";
import { DesktopAppHint, GearIcon, Screen } from "./parts";
import {
  Cancelled,
  type Loaded,
  type Progress,
  UNDO_MS,
  errorText,
  itemBytes,
  useLiveUpdates,
  useOutdated,
  useOtherSpaces,
  usePendingDeletes,
  useTransfer,
} from "./hooks";
import { Composer, type Draft, EMPTY_DRAFT } from "./Composer";
import { ShareLinkSheet } from "./ShareLink";
import { ClipCard } from "./ClipCard";
import { SettingsSheet } from "./SettingsSheet";
import { AddDevices } from "./AddDevices";
import { SpacePicker } from "./SpacePicker";
import { NewClipsDot } from "../shared/NewClipsDot";
import { LiveStatus } from "../shared/LiveStatus";

const TTL_KEY = "yacs.ttl";
/** Sends bigger than this show a progress bar; smaller ones are over in a blink. */
const PROGRESS_BYTES = 256 * 1024;
/** While the app is open without a live connection, look for new clips this often. */
const POLL_MS = 10_000;
/** How often relative times ("2 min ago") are redrawn. */
const TICK_MS = 30_000;
/** A failed refresh keeps the clips it had, with `error` set, instead of hiding them. */
type List =
  | { state: "loading" }
  | { state: "ok"; clips: ClipMeta[]; error?: string }
  | { state: "error"; message: string };
/** `undo`: the clips just deleted, which Undo brings back. */
type Toast = { kind: "ok" | "error"; text: string; undo?: string[] };
/** What "Send as link" is about to send: `draft`, or a clip from the list (`draft` null). */
type Sharing = { what: string; size: number; items: () => Promise<ClipItem[]>; bigFiles: File[]; draft: Draft | null };


export function Home(props: {
  stored: Stored;
  current: Session;
  addFirst: boolean;
  draft: Draft;
  onDraft: (change: (draft: Draft) => Draft) => void;
  /** `invite`: the space shown next starts with adding devices (after a reset). */
  onChange: (s: Stored, invite?: boolean) => void;
  /** Join or start another space. */
  onAddSpace: () => void;
}) {
  const { stored, current, onChange } = props;
  const storedNow = useRef(stored);
  storedNow.current = stored;
  /** Spaces not shown that have new clips. */
  const dots = useOtherSpaces(stored);
  const [pickingSpace, setPickingSpace] = useState(false);
  const { secret, token, deviceName } = current;
  const client = useMemo(() => new WebClient({ secret, token, deviceName }), [secret, token, deviceName]);
  const [config, setConfig] = useState<ServerConfig | null>(null);
  const [limits, setLimits] = useState<SpaceLimits | null>(null);
  const [limitsKnown, setLimitsKnown] = useState(false);
  const [list, setList] = useState<List>({ state: "loading" });
  const [loaded, setLoaded] = useState<Record<string, Loaded>>({});
  const [openId, setOpenId] = useState<string | null>(null);
  /** Clips picked to copy or delete together, in pick order. Any at all: picking mode. */
  const [picked, setPicked] = useState<string[]>([]);
  /** When this device copied which clips, to mark them. */
  const [copied, setCopied] = useState<CopiedMarks>(loadCopied);
  const channel = channelOf(secret);
  const copiedHere = copied[channel] ?? {};
  /** Where a Shift-click range starts, and the picks it adds to. */
  const rangeFrom = useRef<{ id: string; picks: string[] } | null>(null);
  const [ttl, setTtl] = useState(() => Number(localStorage.getItem(TTL_KEY)) || 15 * 60);
  const [toast, setToast] = useState<Toast | null>(null);
  const [settings, setSettings] = useState(false);
  /** The "Add your other devices" screen, over Home. */
  const [adding, setAdding] = useState(props.addFirst);
  const [now, setNow] = useState(Date.now());
  const [upload, setUpload] = useState<Progress | null>(null);
  const [drafted, setDrafted] = useState(false);
  /** Sending from the Composer: the clip goes to this space, so it stays shown. */
  const [sendBusy, setSendBusy] = useState(false);
  const sending = sendBusy || upload !== null;
  const [sharing, setSharing] = useState<Sharing | null>(null);
  const outdated = useOutdated(config, upload === null && !drafted);
  const requested = useRef(new Set<string>());
  /** Deleted here but not yet on the relay, with the timer that sends it. */
  const toastTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useTransfer(upload !== null);

  // Files a closed app downloaded but never shared.
  useEffect(() => {
    forgetDownloads();
  }, []);

  const notify = useCallback((kind: Toast["kind"], text: string, undo?: string[]) => {
    clearTimeout(toastTimer.current);
    setToast({ kind, text, undo });
    toastTimer.current = setTimeout(() => setToast(null), undo ? UNDO_MS : kind === "ok" ? 2500 : 6000);
  }, []);

  const {
    deleting,
    schedule: scheduleDelete,
    undo: unscheduleDelete,
  } = usePendingDeletes({
    send: (id) => client.delete(id),
    // Too late for Undo now, so don't offer it.
    committing: (id) => setToast((t) => (t?.undo?.includes(id) ? null : t)),
    deleted: (id) => setList((l) => (l.state === "ok" ? { ...l, clips: l.clips.filter((c) => c.id !== id) } : l)),
    failed: (e) => notify("error", errorText(e)),
  });

  const load = useCallback(
    async (id: string) => {
      if (requested.current.has(id)) return;
      requested.current.add(id);
      setLoaded((l) => ({ ...l, [id]: { state: "loading" } }));
      // Bigger clips take a while to arrive on a slow connection: the open
      // card shows how far along it is rather than a long "Decrypting…".
      let total = 0;
      const progress = throttled(
        (done) => setLoaded((l) => (l[id]?.state === "loading" ? { ...l, [id]: { state: "loading", done, total } } : l)),
        200,
      );
      let result: Loaded;
      try {
        const clip = await client.get(id, (done, size) => {
          if (size <= EAGER_BYTES) return; // over in a blink
          total = size;
          progress.update(done);
        });
        result = clip ? { state: "ok", clip } : { state: "gone" };
      } catch (e) {
        requested.current.delete(id);
        result = { state: "error", message: errorText(e) };
      }
      progress.cancel();
      setLoaded((l) => ({ ...l, [id]: result }));
    },
    [client],
  );

  const refresh = useCallback(async () => {
    setNow(Date.now());
    client.config().then(setConfig, () => {});
    client
      .limits()
      .then(setLimits, () => {})
      .finally(() => setLimitsKnown(true));
    try {
      const listed = await client.list();
      setList({ state: "ok", clips: listed });
      // What's listed while the space is shown is seen: no dot for it elsewhere.
      updateSeen(storedNow.current, (seen) => {
        const next = seenAfterShowing(newestId(listed.map((m) => m.id)), seen[channel]);
        if (next !== undefined) seen[channel] = next;
      });
      setCopied((c) => {
        const next = pruneCopied(c, channel, listed.map((clip) => clip.id));
        saveCopied(next);
        return next;
      });
      const ids = new Set(listed.map((c) => c.id));
      for (const id of requested.current) if (!ids.has(id)) requested.current.delete(id);
      setLoaded((l) => Object.fromEntries(Object.entries(l).filter(([id]) => ids.has(id))));
      if (listed[0]) load(listed[0].id);
      runLimited(
        listed.filter(loadsEagerly).map((c) => () => load(c.id)),
        EAGER_CONCURRENCY,
      );
    } catch (e) {
      const message = errorText(e);
      setList((l) => (l.state === "ok" ? { ...l, error: message } : { state: "error", message }));
    }
  }, [client, load, channel]);

  const live = useLiveUpdates(client, refresh);

  useEffect(() => {
    refresh();
    const onVisible = () => document.visibilityState === "visible" && refresh();
    document.addEventListener("visibilitychange", onVisible);
    const poll = setInterval(() => document.visibilityState === "visible" && !live.current && refresh(), POLL_MS);
    return () => {
      document.removeEventListener("visibilitychange", onVisible);
      clearInterval(poll);
    };
  }, [refresh, live]);

  // "2 min ago" keeps counting while live updates make polling unnecessary,
  // and clips drop out when they expire (the relay sends no event for that).
  useEffect(() => {
    const tick = setInterval(() => document.visibilityState === "visible" && setNow(Date.now()), TICK_MS);
    return () => clearInterval(tick);
  }, []);

  const clips =
    list.state === "ok" ? list.clips.filter((c) => c.expires_at_ms > now && !deleting.includes(c.id)) : [];
  const open = clips.find((c) => c.id === openId) ?? clips[0] ?? null;
  useEffect(() => {
    if (open) load(open.id);
  }, [open, load]);
  const pickedClips = picked.flatMap((id) => clips.filter((c) => c.id === id));
  /** Picks still in the list: expired or deleted ones don't come back. */
  const pickedIds = pickedClips.map((c) => c.id);
  const picking = pickedClips.length > 0;
  // Picks cleared (Done, Cancel, a copy, a delete, expiry): a Shift-click starts afresh.
  useEffect(() => {
    if (!picking) rangeFrom.current = null;
  }, [picking]);
  // Copying several must not wait for decryption once tapped (Safari).
  useEffect(() => {
    for (const id of picked) load(id);
  }, [picked, load]);

  const noteCopied = useCallback((ids: string[]) => {
    setCopied((c) => {
      const next = markCopied(c, channel, ids, Date.now());
      saveCopied(next);
      return next;
    });
  }, [channel]);

  /** A tap while picking, or a ⌘/Ctrl- or Shift-click, picks; a plain click opens. */
  const clickClip = (id: string, e: MouseEvent) => {
    // ⌘ on a Mac, where Ctrl-click is a right-click.
    const mod = guessOs() === "macos" ? e.metaKey : e.ctrlKey;
    const how = mod ? "toggle" : e.shiftKey ? "range" : picking ? "toggle" : null;
    if (!how) {
      setOpenId(id);
      rangeFrom.current = null;
      return;
    }
    e.preventDefault();
    const order = clips.map((c) => c.id);
    if (how === "range") {
      // From the last clip clicked, or else the open one.
      const kept = rangeFrom.current && order.includes(rangeFrom.current.id) ? rangeFrom.current : null;
      const from = kept ?? { id: open?.id ?? id, picks: picking ? pickedIds : [] };
      rangeFrom.current = from;
      setPicked(pickAfterClick(from.picks, order, from.id, id, "range"));
      return;
    }
    const next = pickAfterClick(pickedIds, order, picking ? null : (open?.id ?? null), id, how);
    rangeFrom.current = { id, picks: next.filter((x) => x !== id) };
    setPicked(next);
  };

  /** Esc stops picking, on a computer (once Settings, over it, is closed). */
  useEffect(() => {
    if (!picking || settings) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setPicked([]);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [picking, settings]);

  /** Straight from the tap (Safari). One clip copies as usual; several, their text a line apart. */
  const copyPicked = () => {
    const clips: Clip[] = [];
    for (const c of pickedClips) {
      const l = loaded[c.id];
      if (l?.state === "gone") {
        setPicked(pickedIds.filter((id) => id !== c.id));
        return notify("error", "One of them expired or was deleted, so it's unpicked. Tap Copy again for the rest.");
      }
      if (l?.state === "error") {
        load(c.id); // a failed decrypt tries again
        return notify("error", "One of them couldn't be decrypted. Trying again; tap Copy in a moment.");
      }
      if (l?.state !== "ok") return notify("error", "Still decrypting. Try again in a moment.");
      clips.push(l.clip.clip);
    }
    const ids = pickedClips.map((c) => c.id);
    let write: Promise<void>;
    if (clips.length === 1) {
      write = copyClip(clips[0]); // just one: images, files and formatting as usual
    } else {
      const texts = clips.map((c) => pick(c, "Text"));
      if (texts.some((t) => t === undefined)) return notify("error", "Only text can be copied together. Copy files and images one at a time.");
      if (!navigator.clipboard) return notify("error", "The clipboard only works on an https:// address.");
      write = navigator.clipboard.writeText(joinTexts(texts as string[]));
    }
    write.then(
      () => {
        noteCopied(ids);
        setPicked([]);
        if (!systemShowsCopied()) notify("ok", ids.length === 1 ? "Copied" : `Copied ${ids.length} clips`);
      },
      (e) => notify("error", errorText(e)),
    );
  };

  const changeTtl = (secs: number) => {
    setTtl(secs);
    localStorage.setItem(TTL_KEY, String(secs));
  };

  /** Shows the progress bar while `work` runs. */
  const withProgress = async (work: (progress: (done: number, total: number) => void, signal: AbortSignal) => Promise<Decrypted>) => {
    const controller = new AbortController();
    setUpload({ done: 0, total: 0, cancel: () => controller.abort() });
    try {
      return await work((done, total) => setUpload((u) => u && { ...u, done, total }), controller.signal);
    } catch (e) {
      throw controller.signal.aborted ? new Cancelled() : e;
    } finally {
      setUpload(null);
    }
  };

  const send = async (items: ClipItem[], bigFiles: File[] = []) => {
    const sent =
      bigFiles.length && config ? await withProgress((progress, signal) => client.sendBig(items, bigFiles, ttl, config, progress, signal))
      : itemBytes(items) > PROGRESS_BYTES ? await withProgress((progress, signal) => client.send(items, ttl, progress, signal))
      : await client.send(items, ttl);
    const id = sent.view.meta.id;
    requested.current.add(id);
    setLoaded((l) => ({ ...l, [id]: { state: "ok", clip: sent } }));
    setList((l) => ({ state: "ok", clips: [sent.view.meta, ...(l.state === "ok" ? l.clips : [])] }));
    setOpenId(id);
    // The relay's, since it caps the TTL to the space's plan.
    const { created_at_ms, expires_at_ms } = sent.view.meta;
    notify("ok", `Sent · expires in ${formatDuration(expires_at_ms - created_at_ms)}`);
  };

  const choices = dropChoices(limits);
  const shareDraft = (draft: Draft) => {
    const { text, files } = draft;
    const size = files.reduce((sum, f) => sum + f.size, 0) + text.length;
    const limit = config ? inlineFileLimit(config) : null;
    const big = limit !== null && files.reduce((sum, f) => sum + f.size, 0) > limit;
    const textItems: ClipItem[] = text.trim() ? [{ Text: text }] : [];
    setSharing({
      what: files.length === 1 ? files[0].name : files.length ? `${files.length} files` : "Text",
      size,
      items: async () => (big ? textItems : [...textItems, ...(await fileItems(files))]),
      bigFiles: big ? files : [],
      draft,
    });
  };
  const shareClip = (clip: Decrypted) =>
    setSharing({
      what: clipTitle(clip.view),
      size: itemBytes(clip.clip.items),
      items: async () => clip.clip.items,
      bigFiles: [],
      draft: null,
    });

  /** Hidden at once; deleted for every device unless Undo comes first. */
  const remove = (ids: string[]) => {
    scheduleDelete(ids);
    setPicked([]);
    notify("ok", ids.length === 1 ? "Deleted" : `Deleted ${ids.length} clips`, ids);
  };

  const undoDelete = (ids: string[]) => {
    unscheduleDelete(ids);
    setOpenId(ids[0]);
    clearTimeout(toastTimer.current);
    setToast(null);
  };

  const space = activeSpace(stored)!;
  if (adding) {
    return (
      <AddDevices
        client={client}
        spaceName={space.name}
        first={space.alone === true}
        onJoined={() => onChange(notAlone(stored))}
        onDone={() => {
          setAdding(false);
          refresh();
        }}
      />
    );
  }

  return (
    <Screen>
      <header className="top">
        <span className="brand">YACS</span>
        <button
          className="server"
          title={`Through ${location.host}`}
          aria-haspopup="dialog"
          onClick={() => setPickingSpace(true)}
        >
          <span className="space-choice-name">{space.name}</span>
          {dots.length > 0 && <NewClipsDot label="new clips in another space" />}
          <span aria-hidden="true">▾</span>
        </button>
        <button className="icon" aria-label="Settings" onClick={() => setSettings(true)}>
          <GearIcon />
        </button>
      </header>

      {outdated && (
        <div className="card update">
          <span>There's a new version of YACS.</span>
          <button className="primary" onClick={() => location.reload()}>
            Reload
          </button>
        </div>
      )}

      {space.alone ? (
        <div className="card add-hint">
          <p>
            <b>Add your other devices</b> to copy on one and paste on another.
          </p>
          <div className="desktop-hint-actions">
            <button className="primary" onClick={() => setAdding(true)}>
              Add a device
            </button>
            <button className="ghost" onClick={() => onChange(notAlone(stored))}>
              Not now
            </button>
          </div>
        </div>
      ) : (
        <DesktopAppHint dismissible />
      )}

      <Composer
        draft={props.draft}
        onDraft={props.onDraft}
        ttl={ttl}
        ttlChoices={ttlChoices(ttl, maxTtlSecs(config, limits))}
        config={config}
        maxClipBytes={limits?.max_clip_bytes ?? null}
        limitsKnown={limitsKnown}
        upload={upload}
        onDrafted={setDrafted}
        onBusy={setSendBusy}
        onTtl={changeTtl}
        onSend={send}
        onShareLink={(draft) => (choices ? shareDraft(draft) : notify("error", LINKS_UNAVAILABLE))}
        linking={sharing !== null}
        onError={(text) => notify("error", text)}
      />

      <section className={picking ? "history picking" : "history"}>
        <div className="history-head">
          <h2>History</h2>
          {picking ? (
            <button className="link" onClick={() => setPicked([])}>
              Done
            </button>
          ) : (
            <button className="link" onClick={refresh}>
              Refresh
            </button>
          )}
        </div>
        {list.state === "loading" && <p className="muted center">Loading…</p>}
        {list.state === "error" && <p className="error center">{list.message}</p>}
        {list.state === "ok" && list.error && <p className="error center">Couldn't refresh: {list.error}</p>}
        {list.state === "ok" && clips.length === 0 && (
          <p className="muted center">No clips yet. Send one from here or from another device.</p>
        )}
        {clips.map((meta) => (
          <ClipCard
            key={meta.id}
            meta={meta}
            loaded={loaded[meta.id]}
            now={now}
            open={!picking && meta.id === open?.id}
            picking={picking}
            picked={picked.includes(meta.id)}
            copiedAt={copiedHere[meta.id]}
            onClick={(e) => clickClip(meta.id, e)}
            onLongPress={() => {
              rangeFrom.current = { id: meta.id, picks: pickedIds.filter((x) => x !== meta.id) };
              setPicked(pickedIds.includes(meta.id) ? pickedIds : [...pickedIds, meta.id]);
            }}
            onCopied={() => {
              noteCopied([meta.id]);
              if (!systemShowsCopied()) notify("ok", "Copied");
            }}
            onDelete={() => remove([meta.id])}
            onError={(text) => notify("error", text)}
            onSaved={(text) => notify("ok", text)}
            onShareLink={choices ? shareClip : undefined}
            client={client}
          />
        ))}
      </section>

      {picking && (
        <div className="pick-bar" role="toolbar" aria-label="Picked clips">
          <span className="pick-count">{pickedClips.length} picked</span>
          <button className="primary" onClick={copyPicked}>
            Copy
          </button>
          <button className="ghost danger" onClick={() => remove(pickedClips.map((c) => c.id))}>
            Delete
          </button>
          <button className="ghost" onClick={() => setPicked([])}>
            Cancel
          </button>
        </div>
      )}
      {toast && (
        <div className={`toast ${toast.kind}${picking ? " above-bar" : ""}`}>
          {toast.text}
          {toast.undo && (
            <button className="toast-action" onClick={() => undoDelete(toast.undo!)}>
              Undo
            </button>
          )}
        </div>
      )}
      <LiveStatus text={toast?.text} />
      {pickingSpace && (
        <SpacePicker
          stored={stored}
          dots={dots}
          busy={sending}
          onPick={(channel) => {
            setPickingSpace(false);
            onChange(showSpace(stored, channel));
          }}
          onAdd={() => {
            setPickingSpace(false);
            props.onAddSpace();
          }}
          onClose={() => setPickingSpace(false)}
        />
      )}
      {sharing && choices && (
        <ShareLinkSheet
          what={sharing.what}
          size={sharing.size}
          choices={choices}
          make={async (downloads, ttlSecs, progress, signal) =>
            client.share(await sharing.items(), sharing.bigFiles, { downloads, ttlSecs, label: sharing.what }, config, progress, signal)
          }
          onClose={(made) => {
            // Only the draft that was shared, not one typed or picked since.
            const shared = sharing.draft;
            if (made && shared) {
              props.onDraft((d) => (d.text === shared.text && d.files === shared.files ? EMPTY_DRAFT : d));
            }
            setSharing(null);
          }}
        />
      )}
      {settings && (
        <SettingsSheet
          stored={stored}
          config={config}
          limits={limits}
          sending={sending}
          onClose={() => setSettings(false)}
          onChange={onChange}
          onInvite={() => {
            setSettings(false);
            setAdding(true);
          }}
          onReset={(next) => {
            setSettings(false);
            onChange(next, true);
          }}
          onPlanChanged={() => {
            client.limits().then(setLimits, () => {});
          }}
        />
      )}
    </Screen>
  );
}
