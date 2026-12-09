import { useEffect, useMemo, useState } from "react";
import { type Decrypted, type WebClient, forgetDownloads, openDrop, relayConfig } from "../platform/web";
import { cutText, isImageMime } from "../shared/clip";
import { fileGroups, folderDetail, zipName } from "../shared/files";
import { streamTotal } from "../shared/stream";
import { formatSize } from "../shared/time";
import type { ClipMeta, ServerConfig } from "../shared/types";
import { canSave, pick, savable, shareFiles } from "./clipboard";
import { dropError, dropSummary } from "./drop";
import { type DropLink, isIos } from "./link";
import { CopyIcon, Screen, TransferProgress } from "./parts";
import { type Progress, useObjectUrl, useTransfer } from "./hooks";

const ABOUT = "https://github.com/JonasSeifried/yacs";

type State =
  | { step: "checking" }
  | { step: "empty" }
  | { step: "ask"; meta: ClipMeta }
  | { step: "opening"; meta: ClipMeta }
  | { step: "open"; meta: ClipMeta; clip: Decrypted }
  | { step: "failed"; message: string };

/**
 * A share link: something someone sent, a few downloads at most, read
 * without a space and without touching this device's spaces. Only the free
 * listing is fetched until the tap on Open, so a link preview in a messenger
 * (or opening it to look) doesn't use up a download. What a stranger sent is
 * shown as plain text or an image, never as a page.
 */
export function DropView(props: { link: DropLink; hasSpaces: boolean; onClose: () => void }) {
  const [client, setClient] = useState<WebClient | null>(null);
  const [state, setState] = useState<State>({ step: "checking" });
  const [config, setConfig] = useState<ServerConfig | null>(null);
  const [now, setNow] = useState(Date.now);

  useEffect(() => {
    relayConfig().then(setConfig, () => {});
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(timer);
  }, []);

  const check = async (reader: WebClient) => {
    setState({ step: "checking" });
    try {
      const [meta] = await reader.list();
      setState(meta ? { step: "ask", meta } : { step: "empty" });
    } catch (e) {
      setState({ step: "failed", message: dropError(e) });
    }
  };

  useEffect(() => {
    let stale = false;
    openDrop(props.link.secret).then(
      (reader) => {
        if (stale) return;
        setClient(reader);
        check(reader);
      },
      () => !stale && setState({ step: "failed", message: "This link is damaged. Check that you have all of it." }),
    );
    return () => {
      stale = true;
    };
  }, [props.link.secret]);

  const open = async (meta: ClipMeta) => {
    if (!client) return;
    setState({ step: "opening", meta });
    try {
      const clip = await client.get(meta.id);
      setState(clip ? { step: "open", meta, clip } : { step: "failed", message: dropError({ status: 404 }) });
    } catch (e) {
      setState({ step: "failed", message: dropError(e) });
    }
  };

  return (
    <Screen>
      <div className="card pair drop">
        {state.step === "checking" && <p className="muted">Looking at the link…</p>}
        {state.step === "empty" && (
          <>
            <h1>Nothing here yet</h1>
            <p className="muted">The sender is still uploading it. Try again in a moment.</p>
            <button className="primary" onClick={() => client && check(client)}>
              Try again
            </button>
          </>
        )}
        {(state.step === "ask" || state.step === "opening") && (
          <>
            <h1>Someone sent you something</h1>
            <p className="muted">
              {dropSummary(state.meta, now)}. It's end-to-end encrypted: only this link opens it, and opening it counts
              as one of its downloads.
            </p>
            <button className="primary" onClick={() => open(state.meta)} disabled={state.step === "opening"}>
              {state.step === "opening" ? "Opening…" : "Open"}
            </button>
          </>
        )}
        {state.step === "open" && client && <Opened client={client} meta={state.meta} clip={state.clip} />}
        {state.step === "failed" && (
          <>
            <h1>Can't open this link</h1>
            <p className="error">{state.message}</p>
          </>
        )}
      </div>
      <div className="drop-foot">
        <p className="muted small">
          Sent with <a href={ABOUT} target="_blank" rel="noreferrer">YACS</a>, which copies and pastes between your
          own devices, end-to-end encrypted.
        </p>
        <button className="ghost" onClick={props.onClose}>
          {props.hasSpaces ? "Back to YACS" : "Get YACS"}
        </button>
        {config?.abuse && (
          <p className="muted small">
            <a href="/abuse" target="_blank" rel="noreferrer">
              Report this link
            </a>{" "}
            if it carries something it shouldn't.
          </p>
        )}
      </div>
    </Screen>
  );
}

function Opened(props: { client: WebClient; meta: ClipMeta; clip: Decrypted }) {
  const { clip, meta } = props;
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [download, setDownload] = useState<Progress | null>(null);
  /** Downloaded files waiting for a tap to share them (iOS wants a fresh one). */
  const [ready, setReady] = useState<File[] | null>(null);
  useTransfer(download !== null);

  const text = useMemo(() => plainText(clip), [clip]);
  const preview = useMemo(() => (text === null ? null : cutText(text)), [text]);
  const stream = pick(clip.clip, "Stream");
  const inline = !stream && canSave(clip.clip);
  const files = clip.view.files;
  const image = pick(clip.clip, "Image") ?? (files.length === 1 ? pick(clip.clip, "File") : undefined);
  const shown = image && isImageMime(image.mime) ? image : undefined;
  const blob = useMemo(() => (shown ? new Blob([shown.data as Uint8Array<ArrayBuffer>], { type: shown.mime }) : null), [shown]);
  const url = useObjectUrl(blob);

  const copy = () => {
    if (text === null) return;
    if (!navigator.clipboard) return setError("The clipboard only works on an https:// address.");
    navigator.clipboard.writeText(text).then(
      () => setNotice("Copied"),
      (e) => setError(dropError(e)),
    );
  };

  const fetchFiles = async () => {
    if (!stream) return;
    const controller = new AbortController();
    setDownload({ done: 0, total: streamTotal(stream), cancel: () => controller.abort() });
    setError(null);
    try {
      const names = stream.files.map((f) => f.name);
      const empty = clip.clip.empty_folders ?? [];
      const progress = (done: number) => setDownload((d) => d && { ...d, done });
      // Several files go as one zip: one pass over the chunks, since each
      // fetch counts against the link's downloads.
      const file =
        stream.files.length === 1 && !empty.length
          ? await props.client.download(meta.id, stream, 0, progress, controller.signal)
          : await props.client.downloadZip(meta.id, stream, empty, zipName(names, "yacs", empty), progress, controller.signal);
      if (file) setReady([file]);
      else setNotice("Saved to your downloads");
    } catch (e) {
      if (!controller.signal.aborted) setError(dropError(e));
      forgetDownloads(meta.id);
    } finally {
      setDownload(null);
    }
  };
  const save = (files: File[]) =>
    shareFiles(files)
      .then((done) => {
        if (done && ready) forgetDownloads(meta.id);
      })
      .catch((e) => setError(dropError(e)));

  const saveLabel = isIos() ? "Save / Share" : "Save";
  return (
    <>
      <h1>{files.length ? (files.length === 1 ? files[0].name : `${fileGroups(files, clip.view.emptyFolders).length} items`) : "Someone sent you this"}</h1>
      {url && <img className="clip-image" src={url} alt="" />}
      {files.length > 0 && (
        <ul className="clip-files">
          {fileGroups(files, clip.view.emptyFolders).map((g, i) => (
            <li key={i}>
              <span className="file-name">{g.name}</span>
              <span className="muted">{g.folder ? `${folderDetail(g)} · ${formatSize(g.size)}` : formatSize(g.size)}</span>
            </li>
          ))}
        </ul>
      )}
      {preview && !files.length && (
        <pre className="clip-text drop-text">
          {preview.text}
          {preview.cut && <span className="muted">{"\n"}… (cut short here; Copy gets everything)</span>}
        </pre>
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
      {error && <p className="error">{error}</p>}
      {notice && <p className="muted small">{notice}</p>}
      <div className="clip-actions">
        {text !== null && !files.length && (
          <button className="primary" onClick={copy}>
            <CopyIcon /> Copy
          </button>
        )}
        {stream && !download && (
          <button className="primary" onClick={() => (ready ? save(ready) : fetchFiles())}>
            {ready ? (isIos() ? "Share" : "Save") : `Download ${formatSize(streamTotal(stream))}`}
          </button>
        )}
        {inline && (
          <button className={text === null || files.length ? "primary" : "ghost"} onClick={() => save(savable(clip.clip, "yacs"))}>
            {saveLabel}
          </button>
        )}
      </div>
    </>
  );
}

/**
 * The clip's text, or the text in its HTML (parsed, never shown as a page:
 * nothing runs, nothing loads). Null without either.
 */
function plainText(clip: Decrypted): string | null {
  const text = pick(clip.clip, "Text");
  if (text !== undefined) return text;
  const html = pick(clip.clip, "Html");
  if (html === undefined) return null;
  return new DOMParser().parseFromString(html, "text/html").body.textContent ?? "";
}
