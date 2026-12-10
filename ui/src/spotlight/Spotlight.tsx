import { type MouseEvent, type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { platform } from "../platform";
import { type ClipIcon, clipIcon, clipTitle, isImageMime, previewDocument, previewKind } from "../shared/clip";
import { fileGroups, folderDetail } from "../shared/files";
import { guessOs, modKey } from "../shared/hotkey";
import { LINKS_UNAVAILABLE, dropChoices, linkTerms, maxTtlSecs } from "../shared/plan";
import { percentDone, phaseText, transferPhase } from "../shared/progress";
import { loadsEagerly } from "../shared/async";
import { formatDuration, formatSize, ttlChoices } from "../shared/time";
import type { ClipMeta, FileInfo, ServerConfig, SpaceLimits, Status, Transfer } from "../shared/types";
import { type CopiedMarks, loadCopied, markCopied, pickAfterClick, pruneCopied, saveCopied } from "../shared/picks";
import { SPACE_PANEL, SpaceTabs } from "./SpaceTabs";
import { LiveStatus } from "../shared/LiveStatus";
import { type Loaded, useClipList } from "./useClipList";
import { usePendingDeletes } from "./usePendingDeletes";
import { several, useSpotlightKeys } from "./useSpotlightKeys";
/** `undo`: the clips just deleted, which ⌘Z brings back. `reveal`: a file just saved, to show in Finder or Explorer. */
type Notice = { kind: "ok" | "info" | "error"; text: string; undo?: string[]; reveal?: string };

/** How long "Sent" stays up before Spotlight gets out of the way. */
const SENT_HIDE_MS = 5000;
/** Sends bigger than this show a progress bar; smaller ones are over in a blink. */
const SENDING_BAR_BYTES = 256 * 1024;

export function Spotlight() {
  const [status, setStatus] = useState<Status | null>(null);
  const [config, setConfig] = useState<ServerConfig | null>(null);
  const [limits, setLimits] = useState<SpaceLimits | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  /** ⌘/Ctrl- or Shift-clicked clips, in click order; two or more copy and delete together. */
  const [picked, setPicked] = useState<string[]>([]);
  /** When this computer copied which clips, to mark them. */
  const [copied, setCopied] = useState<CopiedMarks>(loadCopied);
  /** A clip whose big files are downloading, and its space: copied once they're done. */
  const pendingCopy = useRef<{ space: string; id: string } | null>(null);
  /** Where a Shift-click range starts, and the picks it adds to (as in Finder and Explorer). */
  const rangeFrom = useRef<{ id: string; picks: string[] } | null>(null);
  const [ttl, setTtl] = useState(15 * 60);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [busy, setBusy] = useState(false);
  /** A big upload or download running in the background. */
  const [transfer, setTransfer] = useState<Transfer | null>(null);
  /** How far sending the clipboard got, once it's big enough to show. */
  const [sending, setSending] = useState<{ done: number; total: number } | null>(null);
  /** Just sent: another ⌘V would send the same clipboard again, so it closes instead. */
  const [sent, setSent] = useState(false);
  const hideTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const os = status?.os ?? guessOs();
  /** The space shown, which every request names: set at once when switching, before the status says so. */
  const [spaceId, setSpaceId] = useState<string | null>(null);
  /** Spaces not shown that have new clips. */
  const [dots, setDots] = useState<string[]>([]);
  /** ⌘ (Ctrl) is held: the tabs show their shortcuts. */
  const [modHeld, setModHeld] = useState(false);
  const { list, loaded, now, shown, show, load, reloadList, addSent, drop } = useClipList((listed, space) =>
    setCopied((c) => {
      const next = pruneCopied(c, space, listed.map((clip) => clip.id));
      saveCopied(next);
      return next;
    }),
  );
  const {
    deleting,
    schedule: scheduleDelete,
    undo: unscheduleDelete,
    flush: flushDeletes,
  } = usePendingDeletes({
    // Too late for ⌘Z now, so don't offer it.
    committing: (id) => setNotice((n) => (n?.undo?.includes(id) ? null : n)),
    deleted: drop,
    failed: (e) => setNotice({ kind: "error", text: String(e) }),
  });

  /** The "hide after copying or sending" setting; a ref so listeners see changes. */
  const hideAfterUse = useRef(true);
  /** After a copy or send: hides unless the settings say to stay open. */
  const hideAfter = useCallback((ms: number) => {
    clearTimeout(hideTimer.current);
    if (!hideAfterUse.current) return;
    if (ms === 0) platform.hideSpotlight();
    else hideTimer.current = setTimeout(() => platform.hideSpotlight(), ms);
  }, []);
  const cancelHide = useCallback(() => {
    clearTimeout(hideTimer.current);
    setSent(false);
  }, []);

  const clips = list.state === "ok" ? list.clips.filter((c) => !deleting.includes(c.id)) : [];
  const selected = clips.find((c) => c.id === selectedId) ?? clips[0] ?? null;
  const pickedClips = picked.flatMap((id) => clips.filter((c) => c.id === id));
  /** Picks still in the list: expired or deleted ones don't come back. */
  const pickedIds = pickedClips.map((c) => c.id);
  const many = pickedClips.length > 1;
  // Picks cleared (Esc, delete, expiry): a Shift-click starts afresh.
  useEffect(() => {
    if (!many) rangeFrom.current = null;
  }, [many]);

  const noteCopied = useCallback((space: string, ids: string[]) => {
    setCopied((c) => {
      const next = markCopied(c, space, ids, Date.now());
      saveCopied(next);
      return next;
    });
  }, []);

  const refresh = useCallback(async () => {
    const s = await platform.status();
    setStatus(s);
    hideAfterUse.current = s.hideAfterUse;
    platform.transferStatus().then(setTransfer, () => {});
    setTtl(s.defaultTtlSecs);
    setSpaceId(s.space?.id ?? null);
    show(s.space?.id ?? null);
    if (s.spaces.length > 1) platform.unseenSpaces().then(setDots, () => {});
    else setDots([]);
    if (!s.space) return;
    // Replies for a space no longer shown (switched meanwhile) are dropped.
    const space = s.space.id;
    platform.serverConfig(space).then((c) => shown.current === space && setConfig(c), () => {});
    platform.spaceLimits(space).then((l) => shown.current === space && setLimits(l), () => {});
    await reloadList();
  }, [show, reloadList, shown]);

  /**
   * Shows another space: deletes waiting for ⌘Z go to the space they were
   * made in first, picks and the notice go, and its clips and limits load
   * (once the switch is done: `onStatusChanged`).
   */
  const switchTo = useCallback(
    (id: string) => {
      if (id === spaceId) return;
      flushDeletes();
      cancelHide();
      setSelectedId(null);
      setPicked([]);
      rangeFrom.current = null;
      setNotice(null);
      setConfig(null);
      setLimits(null);
      setSpaceId(id);
      show(id);
      setDots((d) => d.filter((x) => x !== id));
      platform.switchSpace(id).catch((e) => setNotice({ kind: "error", text: String(e) }));
    },
    [spaceId, flushDeletes, cancelHide, show],
  );

  // The tabs show ⌘1–⌘9 while ⌘ (Ctrl) is held.
  useEffect(() => {
    const modifier = os === "macos" ? "Meta" : "Control";
    const down = (e: KeyboardEvent) => e.key === modifier && setModHeld(true);
    const up = (e: KeyboardEvent) => e.key === modifier && setModHeld(false);
    const off = () => setModHeld(false);
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", off);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", off);
    };
  }, [os]);

  useEffect(() => {
    refresh();
    const onShown = () => {
      cancelHide();
      setSelectedId(null); // back to the newest
      setPicked([]);
      rangeFrom.current = null;
      setNotice(null);
      setBusy(false);
      refresh();
    };
    const subscriptions = [
      platform.onSpotlightShown(onShown),
      platform.onStatusChanged(refresh),
      // Live updates from the relay: keeps the chosen expiry and selection.
      platform.onClipsChanged((space) => space === shown.current && reloadList()),
      platform.onError((text) => setNotice({ kind: "error", text })),
      platform.onTransferChanged(({ transfer, finished }) => {
        setTransfer(transfer);
        if (!finished) return;
        setNotice({ kind: finished.ok ? "ok" : finished.cancelled ? "info" : "error", text: finished.message });
        if (finished.ok && finished.direction === "upload") reloadList();
        if (finished.direction === "download") {
          if (finished.ok && pendingCopy.current) noteCopied(pendingCopy.current.space, [pendingCopy.current.id]);
          pendingCopy.current = null;
        }
        // The files are on the clipboard now: paste them where you were.
        if (finished.ok && finished.direction === "download") hideAfter(0);
      }),
    ];
    return () => subscriptions.forEach((s) => s.then((unsubscribe) => unsubscribe()));
  }, [refresh, reloadList, cancelHide, noteCopied, hideAfter]);

  useEffect(() => {
    if (selected) load(selected.id);
  }, [selected, load]);

  const choices = ttlChoices(ttl, maxTtlSecs(config, limits));
  const changeTtl = useCallback((secs: number) => {
    setTtl(secs);
    platform.setDefaultTtl(secs).catch((e) => setNotice({ kind: "error", text: String(e) }));
  }, []);

  /** `plain`: formatted text without the formatting (⇧↵). */
  const copy = useCallback(async (plain = false) => {
    if (!selected || busy || !spaceId) return;
    setBusy(true);
    try {
      if (many) {
        const ids = pickedClips.map((c) => c.id);
        await platform.copyClips(spaceId, ids);
        noteCopied(spaceId, ids);
        hideAfter(0);
      } else if (await platform.copyClip(spaceId, selected.id, plain)) {
        noteCopied(spaceId, [selected.id]);
        hideAfter(0); // paste right away in the app that was in front
      } else {
        // Big files download first; the transfer bar shows how far.
        pendingCopy.current = { space: spaceId, id: selected.id };
      }
    } catch (e) {
      setNotice({ kind: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  }, [spaceId, selected, busy, many, pickedClips, noteCopied, hideAfter]);

  /** ⌘S: the selected clip's image as a file in Downloads, for when a picture is needed rather than a paste. */
  const saveImage = useCallback(async () => {
    if (!selected || busy || many || !spaceId || !canSaveImage(loaded[selected.id])) return;
    setBusy(true);
    try {
      const path = await platform.saveClipImage(spaceId, selected.id);
      const name = path.split(/[\\/]/).pop() ?? path;
      setNotice({ kind: "ok", text: `Saved ${name} to Downloads`, reveal: path });
    } catch (e) {
      setNotice({ kind: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  }, [spaceId, selected, busy, many, loaded]);

  /**
   * ⌘L: a link to the selected clip with the defaults (two opens, a day
   * or the plan's most), copied, for someone without YACS.
   */
  const shareLink = useCallback(async () => {
    if (!selected || busy || many || !spaceId) return;
    const link = dropChoices(limits);
    if (!link) {
      setNotice({ kind: "error", text: LINKS_UNAVAILABLE });
      return;
    }
    setBusy(true);
    setNotice({ kind: "info", text: "Creating a link…" });
    try {
      const made = await platform.shareClip(spaceId, selected.id, link.defaultDownloads, link.defaultTtlSecs);
      await platform.copyLink(made.url);
      const terms = `It ${linkTerms(made.downloads, made.expiresAtMs, Date.now())}.`;
      if (made.upload) {
        setTransfer(made.upload);
        setNotice({ kind: "info", text: `Link copied. It works once the upload is done. ${terms}` });
      } else {
        setNotice({ kind: "ok", text: `Link copied. ${terms}` });
      }
    } catch (e) {
      setNotice({ kind: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  }, [spaceId, selected, busy, many, limits]);

  const send = useCallback(async () => {
    if (busy || !spaceId) return;
    setBusy(true);
    setNotice({ kind: "info", text: "Encrypting and sending…" });
    try {
      const { clip, upload, note } = await platform.sendClipboard(spaceId, ttl, (done, total) => {
        if (total > SENDING_BAR_BYTES) setSending({ done, total });
      });
      setSending(null);
      // Switched to another space meanwhile: the clip is in the one it was sent to, not this one.
      if (shown.current !== spaceId) {
        const to = status?.spaces.find((s) => s.id === spaceId)?.name;
        setNotice({ kind: "ok", text: to ? `Sent to ${to}` : "Sent" });
        if (!clip) setTransfer(upload);
        setBusy(false);
        return;
      }
      if (!clip) {
        // Big files: they upload in the background and show up when done.
        setTransfer(upload);
        setNotice(note ? { kind: "info", text: note } : null);
        setBusy(false);
        return;
      }
      addSent(clip);
      setSelectedId(clip.meta.id);
      const sentText = `Sent · expires in ${formatDuration(ttl * 1000)}`;
      setNotice({ kind: "ok", text: note ? `${sentText} · ${note}` : sentText });
      setSent(true);
      setBusy(false); // `sent` keeps a second ⌘V from sending again
      hideAfter(SENT_HIDE_MS);
    } catch (e) {
      setSending(null);
      setNotice({ kind: "error", text: String(e) });
      setBusy(false);
    }
  }, [spaceId, status, busy, ttl, hideAfter, addSent, shown]);

  /** Hidden at once; deleted for every device unless ⌘Z comes first. */
  const remove = useCallback(() => {
    if (!selected || busy || !spaceId) return;
    const ids = many ? pickedClips.map((c) => c.id) : [selected.id];
    scheduleDelete(spaceId, ids);
    setPicked([]);
    // The selected clip stays if it wasn't deleted; else the next one that's left.
    if (ids.includes(selected.id)) {
      const index = clips.indexOf(selected);
      const after = clips.slice(index).find((c) => !ids.includes(c.id));
      const before = clips.slice(0, index).reverse().find((c) => !ids.includes(c.id));
      setSelectedId((after ?? before)?.id ?? null);
    }
    setNotice({ kind: "info", text: ids.length > 1 ? `Deleted ${ids.length} clips` : "Deleted", undo: ids });
  }, [spaceId, selected, clips, busy, many, pickedClips, scheduleDelete]);

  const undoDelete = useCallback(
    (ids: string[]) => {
      unscheduleDelete(ids);
      setSelectedId(ids[0]);
      setPicked(ids.length > 1 ? ids : []);
      setNotice(null);
    },
    [unscheduleDelete],
  );

  /** ⌘-click (Ctrl-click off a Mac) picks one more or one less, Shift-click a range; a plain click just selects. */
  const click = (id: string, e: MouseEvent) => {
    const how = (os === "macos" ? e.metaKey : e.ctrlKey) ? "toggle" : e.shiftKey ? "range" : "only";
    if (how !== "only") {
      e.preventDefault(); // Shift-click would select text
      // ⌘C and ↵ then copy the picks, not text left highlighted in the preview.
      window.getSelection()?.removeAllRanges();
    }
    const order = clips.map((c) => c.id);
    if (how === "range") {
      const kept = rangeFrom.current && order.includes(rangeFrom.current.id) ? rangeFrom.current : null;
      const from = kept ?? { id: selected?.id ?? id, picks: many ? pickedIds : [] };
      rangeFrom.current = from;
      setPicked(several(pickAfterClick(from.picks, order, from.id, id, "range")));
      setSelectedId(id);
      return;
    }
    const next = how === "only" ? [] : several(pickAfterClick(pickedIds, order, selected?.id ?? null, id, how));
    // Unpicking down to one clip: that one is what ↵ copies now, not the one just dropped.
    const lone = how === "toggle" && next.length === 0 ? pickedIds.find((x) => x !== id) : undefined;
    rangeFrom.current = { id: lone ?? id, picks: lone ? [] : next.filter((x) => x !== id) };
    setPicked(next);
    setSelectedId(lone ?? id);
  };

  useSpotlightKeys({
    os,
    spaces: status?.spaces ?? [],
    active: spaceId,
    switchTo,
    ready: status !== null,
    inSpace: !!status?.space,
    clips,
    selected,
    many,
    pickedIds,
    choices,
    ttl,
    sent,
    undo: notice?.undo,
    copy,
    send,
    saveImage,
    shareLink,
    remove,
    undoDelete,
    changeTtl,
    cancelHide,
    pick: setPicked,
    select: setSelectedId,
    rangeFrom: (from) => {
      rangeFrom.current = from;
    },
  });

  const space = status?.spaces.find((s) => s.id === spaceId) ?? status?.space ?? null;
  const copiedHere = (spaceId && copied[spaceId]) || {};
  const selectedLoaded = selected ? loaded[selected.id] : undefined;
  const selectedHasFiles =
    selectedLoaded?.state === "ok" && (selectedLoaded.clip.files.length > 0 || selectedLoaded.clip.emptyFolders.length > 0);
  const selectedFormatted =
    selectedLoaded?.state === "ok" &&
    !selectedHasFiles &&
    (selectedLoaded.clip.hasHtml || selectedLoaded.clip.rtf) &&
    !!selectedLoaded.clip.text;
  const selectedSavable = canSaveImage(selectedLoaded);
  return (
    <main className="panel">
      <header className="panel-header">
        <span className="brand">
          <BrandIcon />
          YACS
        </span>
        {status && status.spaces.length > 1 ? (
          <SpaceTabs spaces={status.spaces} active={spaceId} dots={dots} os={os} numbers={modHeld} onSwitch={switchTo} />
        ) : (
          space && (
            <span className="tip tip-start server-tip" data-tip={`Through ${new URL(space.relay).host}`}>
              <span className="server">{space.name}</span>
            </span>
          )
        )}
        {(status?.update || status?.updateInstalling) && (
          <button className="update-pill tip" data-tip="Install it in Settings" onClick={() => platform.openSettings()}>
            {status.updateInstalling ? `Installing ${status.updateInstalling}…` : `Update ${status.update} available`}
          </button>
        )}
        <button
          className="icon-button tip"
          data-tip={`Settings (${modKey(os, ",")})`}
          aria-label="Settings"
          onClick={() => platform.openSettings()}
        >
          <GearIcon />
        </button>
      </header>

      <section
        className="panel-body"
        {...(status && status.spaces.length > 1 && space
          ? { id: SPACE_PANEL, role: "tabpanel", "aria-label": space.name }
          : {})}
      >
        {status && !space ? (
          <Empty title="Set up YACS" detail="Start here, or connect this computer to YACS on your other devices.">
            <button className="primary" onClick={() => platform.openSettings()}>
              Open Settings <kbd>↵</kbd>
            </button>
          </Empty>
        ) : list.state === "loading" && space ? (
          <Empty title="Loading…" detail="" />
        ) : list.state === "error" ? (
          <Empty title="Couldn't load your clips" detail={list.message} />
        ) : list.state === "ok" && clips.length === 0 ? (
          <Empty
            title="No clips yet"
            detail={`Press ${modKey(os, "V")} to send what's on your clipboard, or copy something on another device.${limits?.drops ? ` ${modKey(os, "L")} sends the selected clip as a link, for someone without YACS.` : ""}`}
          />
        ) : list.state === "ok" && selected ? (
          <div className="split">
            <ul
              className="clips"
              role="listbox"
              aria-label="Clips"
              aria-multiselectable="true"
              aria-activedescendant={`clip-${selected.id}`}
            >
              {clips.map((clip) => (
                <ClipRow
                  key={clip.id}
                  meta={clip}
                  loaded={loaded[clip.id]}
                  now={now}
                  selected={clip.id === selected.id}
                  picked={many && picked.includes(clip.id)}
                  copiedAt={copiedHere[clip.id]}
                  onSelect={(e) => click(clip.id, e)}
                  onCopy={() => copy()}
                />
              ))}
            </ul>
            <Preview space={spaceId!} meta={selected} loaded={loaded[selected.id]} now={now} copiedAt={copiedHere[selected.id]} />
          </div>
        ) : null}
      </section>

      {transfer && <TransferBar transfer={transfer} onCancel={() => platform.cancelTransfer()} />}
      {sending ? (
        <TransferBar transfer={{ direction: "upload", label: "clipboard", ...sending }} />
      ) : notice ? (
        <div className={`notice ${notice.kind}`}>
          {notice.text}
          {notice.undo && (
            <button className="link" onClick={() => undoDelete(notice.undo!)} tabIndex={-1}>
              Undo <kbd>{modKey(os, "Z")}</kbd>
            </button>
          )}
          {notice.reveal && (
            <button
              className="link"
              onClick={() => platform.revealFile(notice.reveal!).catch((e) => setNotice({ kind: "error", text: String(e) }))}
              tabIndex={-1}
            >
              {os === "macos" ? "Show in Finder" : os === "windows" ? "Show in Explorer" : "Show in folder"}
            </button>
          )}
        </div>
      ) : (
        list.state === "ok" &&
        list.error && (
          <div className="notice error">
            Couldn't refresh: {list.error}
          </div>
        )
      )}

      <LiveStatus text={sending ? null : (notice?.text ?? (list.state === "ok" && list.error ? `Couldn't refresh: ${list.error}` : null))} />

      <footer className="panel-footer">
        {space && (
          <>
            {selected && many ? (
              <>
                <Hint keys="↵" label={`copy ${pickedClips.length}`} />
                <Hint keys={os === "macos" ? "⌘⌫" : "Del"} label={`delete ${pickedClips.length}`} />
                <Hint keys="esc" label="unpick" />
              </>
            ) : (
              selected && (
                <>
                  <Hint keys="↵" label={selectedHasFiles ? "save & copy" : "copy"} />
                  {selectedFormatted && <Hint keys="⇧↵" label="as text" />}
                  {selectedSavable && <Hint keys={modKey(os, "S")} label="save to Downloads" />}
                  {limits?.drops && <Hint keys={modKey(os, "L")} label="send as link" />}
                  <Hint keys={os === "macos" ? "⌘⌫" : "Del"} label="delete" />
                </>
              )
            )}
            <Hint keys={modKey(os, "V")} label="send clipboard" />
            <label className="ttl tip tip-above" data-tip="Tab / Shift+Tab to change">
              expires in
              <select value={ttl} onChange={(e) => changeTtl(Number(e.target.value))} tabIndex={-1}>
                {choices.map((o) => (
                  <option key={o.secs} value={o.secs}>
                    {o.label}
                  </option>
                ))}
              </select>
              <kbd>⇥</kbd>
            </label>
          </>
        )}
        {!space && <Hint keys="esc" label="close" />}
      </footer>
    </main>
  );
}

/** A picture without files: ⌘S saves it to Downloads (files already go there with ↵). */
function canSaveImage(loaded: Loaded | undefined): boolean {
  return loaded?.state === "ok" && !!loaded.clip.image && loaded.clip.files.length === 0;
}

function ClipRow(props: {
  meta: ClipMeta;
  loaded: Loaded | undefined;
  now: number;
  selected: boolean;
  /** One of several picked clips. */
  picked: boolean;
  /** When this computer copied it, if it did. */
  copiedAt: number | undefined;
  onSelect: (e: MouseEvent) => void;
  onCopy: () => void;
}) {
  const { meta, loaded, now, selected, picked, copiedAt } = props;
  const ref = useRef<HTMLLIElement>(null);
  useEffect(() => {
    if (selected) ref.current?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  const ago = `${formatDuration(now - meta.created_at_ms)} ago`;
  let title: ReactNode;
  let detail = `${ago} · ${formatSize(meta.size)}`;
  let icon: ClipIcon | "locked" = "locked";
  if (loaded?.state === "ok") {
    title = clipTitle(loaded.clip);
    detail = `${loaded.clip.deviceName} · ${ago}`;
    icon = clipIcon(loaded.clip);
  } else if (loaded?.state === "error") {
    title = <span className="muted">Can't decrypt this clip</span>;
  } else if (loaded?.state === "gone") {
    title = <span className="muted">Expired</span>;
  } else {
    // Too big to decrypt for the list: it opens when selected.
    title = `Large clip · ${formatSize(meta.size)}`;
    detail = `${ago} · ${loaded?.state === "loading" ? "downloading…" : "select to open"}`;
  }
  return (
    <li
      ref={ref}
      id={`clip-${meta.id}`}
      role="option"
      aria-selected={selected || picked}
      className={["clip", selected && "selected", picked && "picked"].filter(Boolean).join(" ")}
      onMouseDown={props.onSelect}
      // Double-clicking copies; a quick ⌘/Ctrl- or Shift-click twice is picking.
      onDoubleClick={(e) => !(e.metaKey || e.ctrlKey || e.shiftKey) && props.onCopy()}
    >
      <span className="clip-icon">
        <KindIcon kind={icon} />
      </span>
      <span className="clip-text">
        <span className="clip-title">{title}</span>
        <span className="clip-meta">{detail}</span>
      </span>
      {copiedAt !== undefined && <span className="copied-tag">Copied</span>}
    </li>
  );
}

function Preview(props: { space: string; meta: ClipMeta; loaded: Loaded | undefined; now: number; copiedAt: number | undefined }) {
  const { space, meta, loaded, now, copiedAt } = props;
  const copiedAgo = copiedAt === undefined ? "" : ` · copied ${formatDuration(now - copiedAt)} ago`;
  const expires = `expires in ${formatDuration(meta.expires_at_ms - now)}${copiedAgo}`;
  if (!loaded || loaded.state === "loading") {
    // A large clip has to arrive first, which takes a while on a slow connection.
    const note = loadsEagerly(meta) ? "Decrypting…" : `Downloading ${formatSize(meta.size)} and decrypting…`;
    return <PreviewShell footer={expires}><p className="preview-note">{note}</p></PreviewShell>;
  }
  if (loaded.state === "gone") {
    return <PreviewShell footer="">
      <p className="preview-note">This clip expired or was deleted.</p>
    </PreviewShell>;
  }
  if (loaded.state === "error") {
    return <PreviewShell footer={expires}><p className="preview-note error">{loaded.message}</p></PreviewShell>;
  }

  const { clip } = loaded;
  const files =
    clip.files.length ? (clip.files.length === 1 ? "file" : `${clip.files.length} files`)
    : clip.emptyFolders.length ? "empty folders"
    : 0;
  const formats = [files, clip.text !== null && "text", (clip.hasHtml || clip.rtf) && "formatted", clip.image && "image"]
    .filter(Boolean)
    .join(", ");
  const size = clip.image?.width && clip.image.height ? ` · ${clip.image.width}×${clip.image.height}` : "";
  const footer = `${expires} · ${formatSize(meta.size)} · ${formats}${size}`;
  const kind = previewKind(clip);
  return (
    <PreviewShell footer={footer}>
      {kind === "html" && clip.html !== null && (
        <iframe className="preview-html" sandbox="" srcDoc={previewDocument(clip.html)} title="Preview" tabIndex={-1} />
      )}
      {kind === "text" && (
        <pre className="preview-text">
          {clip.text}
          {clip.textTruncated && <span className="muted">{"\n"}… (preview cut short; copy gets everything)</span>}
        </pre>
      )}
      {kind === "image" && <ImagePreview space={space} id={meta.id} />}
      {kind === "files" && <FilesPreview space={space} id={meta.id} files={clip.files} emptyFolders={clip.emptyFolders} chunked={meta.chunked === true} />}
      {kind === "none" && <p className="preview-note">Rich text without a preview. Copy it to paste with formatting.</p>}
    </PreviewShell>
  );
}

function PreviewShell({ footer, children }: { footer: string; children: ReactNode }) {
  return (
    <div className="preview">
      <div className="preview-content">{children}</div>
      {footer && <div className="preview-footer">{footer}</div>}
    </div>
  );
}

function ImagePreview({ space, id }: { space: string; id: string }) {
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let objectUrl: string | null = null;
    let cancelled = false;
    setUrl(null);
    setError(null);
    platform.clipImage(space, id).then(
      (blob) => {
        if (cancelled) return;
        objectUrl = URL.createObjectURL(blob);
        setUrl(objectUrl);
      },
      (e) => !cancelled && setError(String(e)),
    );
    return () => {
      cancelled = true;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [space, id]);
  if (error) return <p className="preview-note error">{error}</p>;
  return url ? <img className="preview-image" src={url} alt="" /> : <p className="preview-note">Loading image…</p>;
}

/** An image file is shown; the rest are listed. Chunked files aren't fetched until ↵. */
function FilesPreview(props: { space: string; id: string; files: FileInfo[]; emptyFolders: string[]; chunked: boolean }) {
  const { space, id, files, emptyFolders, chunked } = props;
  const image = !chunked && files.length === 1 && isImageMime(files[0].mime);
  const groups = fileGroups(files, emptyFolders);
  const them = groups.length === 1 ? "it" : "them";
  return (
    <div className="preview-files">
      {image && <ImagePreview space={space} id={id} />}
      <ul>
        {groups.map((group, i) => (
          <li key={i}>
            <span className="file-name">{group.name}</span>
            <span className="muted">{group.folder ? `${folderDetail(group)} · ${formatSize(group.size)}` : formatSize(group.size)}</span>
          </li>
        ))}
      </ul>
      <p className="muted small">
        {chunked ? `↵ downloads ${them} to Downloads, then puts ${them} on the clipboard.`
        : `↵ saves ${them} to Downloads and puts ${them} on the clipboard.`}
      </p>
    </div>
  );
}

function TransferBar({ transfer, onCancel }: { transfer: Transfer; onCancel?: () => void }) {
  const { direction, label, done, total } = transfer;
  const starting = transferPhase(done, total) === "starting";
  const verb = direction === "upload" ? "Sending" : "Downloading";
  return (
    <div className="transfer">
      <div className="transfer-text">
        <span className="transfer-label">
          {verb} {label}
        </span>
        <span className="muted">
          {phaseText(done, total)} · {formatSize(done)} of {formatSize(total)}
        </span>
        {onCancel && (
          <button className="link" onClick={onCancel} tabIndex={-1}>
            Cancel
          </button>
        )}
      </div>
      <div className="transfer-track">
        {/* Before any byte moves: connecting, reading and encrypting the first chunk. */}
        <div className={starting ? "transfer-fill indeterminate" : "transfer-fill"} style={starting ? undefined : { width: `${percentDone(done, total)}%` }} />
      </div>
    </div>
  );
}

function Hint({ keys, label }: { keys: string; label: string }) {
  return (
    <span className="hint">
      <kbd>{keys}</kbd> {label}
    </span>
  );
}

function Empty({ title, detail, children }: { title: string; detail: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <p className="empty-title">{title}</p>
      <p className="empty-detail">{detail}</p>
      {children}
    </div>
  );
}

/** Feather-style outlines, drawn at 16 px in the history list. */
const KIND_PATHS: Record<ClipIcon | "locked", ReactNode> = {
  text: <path d="M4 6h16M4 12h16M4 18h10" />,
  formatted: (
    <>
      <path d="M4 20 9.5 5h1L16 20M6.2 14.5h7.6" />
      <path d="M17 11h4M17 15.5h4M17 20h4" />
    </>
  ),
  link: (
    <>
      <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" />
      <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" />
    </>
  ),
  image: (
    <>
      <rect x="3" y="3" width="18" height="18" rx="2" />
      <circle cx="8.5" cy="8.5" r="1.5" />
      <path d="m21 15-5-5L5 21" />
    </>
  ),
  file: (
    <>
      <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
      <path d="M14 2v6h6" />
    </>
  ),
  locked: (
    <>
      <rect x="4" y="11" width="16" height="10" rx="2" />
      <path d="M8 11V7a4 4 0 0 1 8 0v4" />
    </>
  ),
};

function KindIcon({ kind }: { kind: ClipIcon | "locked" }) {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {KIND_PATHS[kind]}
    </svg>
  );
}

/** The app icon: a card stacked on another, on the coral tile (apps/desktop/icon/generate.py). */
function BrandIcon() {
  return (
    <svg className="brand-icon" width="18" height="18" viewBox="0 0 100 100" aria-hidden="true">
      <rect width="100" height="100" rx="24" fill="#e2566f" />
      <mask id="brand-gap">
        <rect width="100" height="100" fill="#fff" />
        <rect x="42.8" y="42.8" width="34.3" height="34.3" rx="9" fill="#000" />
      </mask>
      <rect x="26.5" y="26.5" width="32.5" height="32.5" rx="7.2" fill="#fff" mask="url(#brand-gap)" />
      <rect x="46.4" y="46.4" width="27.1" height="27.1" rx="6.3" fill="#fff" />
    </svg>
  );
}

function GearIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
    </svg>
  );
}
