import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type Decrypted, WebClient, forgetDownloads } from "../platform/web";
import { clipTitle, isImageMime, previewDocument, previewKind } from "../shared/clip";
import { fileGroups, folderDetail, hasFolders, zipName } from "../shared/files";
import { loadsEagerly } from "../shared/async";
import { percentDone } from "../shared/progress";
import { streamTotal } from "../shared/stream";
import { formatDuration, formatSize } from "../shared/time";
import type { ClipMeta } from "../shared/types";
import { canCopy, canSave, copyClip, pick, savable, shareFiles } from "./clipboard";
import { isIos } from "./link";
import { CopyIcon, TransferProgress } from "./parts";
import { type Loaded, type Progress, errorText, useLongPress, useObjectUrl, useTransfer } from "./hooks";

/** Phone-sized text in formatted previews; the desktop's 13px is small here. */
const PREVIEW_FONT_PX = 15;
export function ClipCard(props: {
  meta: ClipMeta;
  loaded: Loaded | undefined;
  now: number;
  open: boolean;
  /** Picking several: a tap picks, so there's no quick Copy. */
  picking: boolean;
  picked: boolean;
  /** When this device copied it, if it did. */
  copiedAt: number | undefined;
  onClick: (e: MouseEvent) => void;
  /** Held down on a touch screen: starts picking. */
  onLongPress: () => void;
  onCopied: () => void;
  onDelete: () => void;
  onError: (text: string) => void;
  onSaved: (text: string) => void;
  /** "Send as link", where the space makes links. */
  onShareLink?: (clip: Decrypted) => void;
  client: WebClient;
}) {
  const { meta, loaded, now, open, picked, copiedAt } = props;
  const [download, setDownload] = useState<Progress | null>(null);
  const press = useLongPress(props.onLongPress);
  /** Downloaded files waiting for a tap to share them (iOS wants a fresh one). */
  const [ready, setReady] = useState<File[] | null>(null);
  useTransfer(download !== null);
  const ago = `${formatDuration(now - meta.created_at_ms)} ago`;
  const expires = `expires in ${formatDuration(meta.expires_at_ms - now)}`;
  const decrypted = loaded?.state === "ok" ? loaded.clip : null;

  const title =
    decrypted ? clipTitle(decrypted.view)
    : loaded?.state === "error" ? "Can't decrypt this clip"
    : loaded?.state === "gone" ? "Expired"
    // Too big to fetch for the list: it arrives when opened.
    : !loadsEagerly(meta) ? "Large clip"
    : "Encrypted clip";
  const detail = decrypted ? `${decrypted.view.deviceName} · ${ago}` : `${ago} · ${formatSize(meta.size)}`;

  // Tapping Copy must reach clipboard.write without awaiting anything (Safari).
  const copy = () => {
    if (!decrypted) return;
    copyClip(decrypted.clip).then(props.onCopied, (e) => props.onError(errorText(e)));
  };
  /** Formatted text without its formatting, for apps that paste it badly. */
  const plainText = decrypted && (decrypted.view.hasHtml || decrypted.view.rtf) ? pick(decrypted.clip, "Text") : undefined;
  const copyPlain = () => {
    if (plainText === undefined) return;
    if (!navigator.clipboard) return props.onError("The clipboard only works on an https:// address.");
    navigator.clipboard.writeText(plainText).then(props.onCopied, (e) => props.onError(errorText(e)));
  };
  const quickCopy = !open && !props.picking && decrypted !== null && canCopy(decrypted.clip);

  const stream = decrypted ? pick(decrypted.clip, "Stream") : undefined;
  /** Chunked files, one after another. */
  const fetchFiles = async () => {
    if (!stream) return;
    const controller = new AbortController();
    const total = streamTotal(stream);
    setDownload({ done: 0, total, cancel: () => controller.abort() });
    const files: File[] = [];
    let before = 0;
    try {
      const names = stream.files.map((f) => f.name);
      const empty = decrypted?.clip.empty_folders ?? [];
      if (hasFolders(names, empty)) {
        // Folders: browsers can't save them, so it's one zip.
        const name = zipName(names, `yacs-${meta.id}`, empty);
        const progress = (done: number) => setDownload((d) => d && { ...d, done });
        const zip = await props.client.downloadZip(meta.id, stream, empty, name, progress, controller.signal);
        if (zip) setReady([zip]);
        else props.onSaved("Saved to your downloads");
        return;
      }
      for (const [i, info] of stream.files.entries()) {
        const progress = (done: number) => setDownload((d) => d && { ...d, done: before + done });
        const file = await props.client.download(meta.id, stream, i, progress, controller.signal);
        if (file) files.push(file);
        before += info.size;
      }
      if (files.length) setReady(files);
      else props.onSaved(stream.files.length === 1 ? "Saved to your downloads" : `${stream.files.length} files saved to your downloads`);
    } catch (e) {
      if (!controller.signal.aborted) props.onError(errorText(e));
      forgetDownloads(meta.id);
    } finally {
      setDownload(null);
    }
  };
  const share = (files: File[]) =>
    shareFiles(files)
      .then((done) => {
        setReady(null);
        // A browser download may still be reading them; the next start cleans up then.
        if (done) forgetDownloads(meta.id);
      })
      .catch((e) => props.onError(errorText(e)));

  return (
    <article
      className={["card clip", open && "open", picked && "picked"].filter(Boolean).join(" ")}
      aria-selected={picked}
      onPointerDownCapture={press.reset}
      onClick={(e) => {
        if (press.consumeClick()) return;
        // Buttons and the preview inside an open clip keep their own clicks.
        const inside = (e.target as Element).closest("button, a, input, select, .clip-body");
        if (!open || ((e.metaKey || e.ctrlKey || e.shiftKey) && !inside)) props.onClick(e);
      }}
    >
      <div className="clip-top">
        <div className="clip-head" {...press.handlers}>
          <span className={decrypted ? "clip-title" : "clip-title muted"}>{title}</span>
          {/* Next to the details, so the title keeps the whole width. */}
          <span className="clip-head-row">
            <span className="clip-meta">{detail}</span>
            {copiedAt !== undefined && <span className="copied-tag">Copied</span>}
          </span>
        </div>
        {quickCopy && (
          <button
            className="quick-copy"
            aria-label="Copy"
            onClick={(e) => {
              e.stopPropagation(); // copies without opening the clip
              copy();
            }}
          >
            <CopyIcon />
          </button>
        )}
      </div>
      {open && (
        <>
          <div className="clip-body">
            {!loaded || loaded.state === "loading" ? (
              <Arriving loaded={loaded} eager={loadsEagerly(meta)} />
            ) : loaded.state === "error" ? (
              <p className="error">{loaded.message}</p>
            ) : loaded.state === "gone" ? (
              <p className="muted">This clip expired or was deleted.</p>
            ) : (
              <ClipPreview clip={loaded.clip} />
            )}
            {download && (
              <TransferProgress verb="Downloading" progress={download}>
                Keep this screen open until the download finishes.
              </TransferProgress>
            )}
            {ready && (
              <p className="muted small">
                {isIos() ? "Downloaded. Tap Share to save it to Files or Photos, or send it to an app." : "Downloaded. Tap Save to keep it."}
              </p>
            )}
          </div>
          <div className="clip-actions">
            {(!decrypted || canCopy(decrypted.clip)) && (
              <button className="primary" onClick={copy} disabled={!decrypted}>
                Copy
              </button>
            )}
            {plainText !== undefined && (
              <button className="ghost" onClick={copyPlain}>
                Copy as text
              </button>
            )}
            {decrypted && canSave(decrypted.clip) && !download && (
              <button
                className={canCopy(decrypted.clip) ? "ghost" : "primary"}
                onClick={() =>
                  ready ? share(ready)
                  : stream ? fetchFiles()
                  : shareFiles(savable(decrypted.clip, `yacs-${meta.id}`)).catch((e) => props.onError(errorText(e)))
                }
              >
                {ready ? (isIos() ? "Share" : "Save")
                : stream ? `Download ${formatSize(streamTotal(stream))}`
                : isIos() ? "Save / Share"
                : "Save"}
              </button>
            )}
            {decrypted && !stream && props.onShareLink && (
              <button className="ghost" onClick={() => props.onShareLink!(decrypted)}>
                Send as link
              </button>
            )}
            <button className="ghost danger" onClick={props.onDelete}>
              Delete
            </button>
            <span className="clip-meta right">{expires}</span>
          </div>
        </>
      )}
    </article>
  );
}

/**
 * An opened clip on its way: a big one shows how much of it arrived (a few
 * MB take a while on a slow connection), then it's decrypted in a blink.
 */
function Arriving({ loaded, eager }: { loaded: Loaded | undefined; eager: boolean }) {
  const { done, total } = loaded?.state === "loading" ? loaded : {};
  if (done === undefined || !total) return <p className="muted">{eager ? "Decrypting…" : "Downloading…"}</p>;
  if (done >= total) return <p className="muted">Decrypting…</p>;
  const percent = percentDone(done, total);
  return (
    <div className="transfer">
      <div className="transfer-text">
        <span>Downloading · {percent}%</span>
        <span className="muted">
          {formatSize(done)} of {formatSize(total)}
        </span>
      </div>
      <div className="transfer-track">
        <div className="transfer-fill" style={{ width: `${percent}%` }} />
      </div>
    </div>
  );
}

function ClipPreview({ clip }: { clip: Decrypted }) {
  const files = clip.view.files;
  const imageFile = files.length === 1 && isImageMime(files[0].mime) ? pick(clip.clip, "File") : undefined;
  const image = pick(clip.clip, "Image") ?? imageFile;
  const blob = useMemo(
    () => (image ? new Blob([image.data as Uint8Array<ArrayBuffer>], { type: image.mime }) : null),
    [image],
  );
  const url = useObjectUrl(blob);
  // Sanitizing again on every render (progress, the clock) adds up.
  const html = clip.view.html;
  const srcDoc = useMemo(() => (html === null ? null : previewDocument(html, PREVIEW_FONT_PX)), [html]);
  const kind = previewKind(clip.view);
  if (kind === "files") {
    return (
      <>
        {imageFile && url && <img className="clip-image" src={url} alt="" />}
        <ul className="clip-files">
          {fileGroups(files, clip.view.emptyFolders).map((g, i) => (
            <li key={i}>
              <span className="file-name">{g.name}</span>
              <span className="muted">{g.folder ? `${folderDetail(g)} · ${formatSize(g.size)}` : formatSize(g.size)}</span>
            </li>
          ))}
        </ul>
      </>
    );
  }
  if (kind === "image") return url ? <img className="clip-image" src={url} alt="" /> : null;
  if (kind === "html" && srcDoc !== null) {
    return <HtmlPreview srcDoc={srcDoc} />;
  }
  if (kind === "text") {
    return (
      <pre className="clip-text">
        {clip.view.text}
        {clip.view.textTruncated && <span className="muted">{"\n"}… (preview cut short; copy gets everything)</span>}
      </pre>
    );
  }
  return <p className="muted">Rich text without a preview. Copy works in apps that take it.</p>;
}

/**
 * Sized to its content, up to the cap in CSS, so a line of text doesn't sit
 * in a tall empty box. `allow-same-origin` lets this page measure it; scripts
 * stay off (no `allow-scripts`, and the document's CSP blocks them too).
 */
function HtmlPreview({ srcDoc }: { srcDoc: string }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [height, setHeight] = useState<number>();
  const observer = useRef<ResizeObserver>(undefined);
  // Watches the body, so late images and rewrapping (rotating the phone)
  // resize it too. Each load is a new document, so it starts over.
  const onLoad = useCallback(() => {
    observer.current?.disconnect();
    // The body, not the root: the root is never shorter than the frame.
    const body = ref.current?.contentDocument?.body;
    if (!body) return;
    const measure = () => {
      const style = body.ownerDocument.defaultView?.getComputedStyle(body);
      const margins = style ? parseFloat(style.marginTop) + parseFloat(style.marginBottom) : 0;
      setHeight(Math.ceil(body.getBoundingClientRect().height + margins));
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    observer.current = new ResizeObserver(measure);
    observer.current.observe(body);
  }, []);
  useEffect(() => () => observer.current?.disconnect(), []);
  return (
    <iframe
      ref={ref}
      className="clip-html"
      sandbox="allow-same-origin"
      srcDoc={srcDoc}
      title="Preview"
      onLoad={onLoad}
      style={height === undefined ? undefined : { height }}
    />
  );
}
