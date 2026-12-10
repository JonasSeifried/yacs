import { useEffect, useRef, useState } from "react";
import { isImageMime } from "../shared/clip";
import { LiveStatus } from "../shared/LiveStatus";
import { inlineFileLimit } from "../shared/stream";
import { formatSize } from "../shared/time";
import type { ClipItem, ServerConfig } from "../shared/types";
import { fileItems, readClipboard } from "./clipboard";
import { TransferProgress } from "./parts";
import { Cancelled, type Progress, SEND_ON_LAUNCH_MS, errorText, sendsShared, takeSendOnLaunch, useObjectUrl } from "./hooks";

/** What's typed or picked to send: kept by `App`, so switching spaces doesn't lose it. */
export interface Draft {
  text: string;
  files: File[];
}

export const EMPTY_DRAFT: Draft = { text: "", files: [] };

export function Composer(props: {
  draft: Draft;
  onDraft: (change: (draft: Draft) => Draft) => void;
  ttl: number;
  ttlChoices: { secs: number; label: string }[];
  /** The relay's limits, once known. */
  config: ServerConfig | null;
  /** The space's plan limit per clip, if it has one. */
  maxClipBytes: number | null;
  /** Whether the space's limits were fetched (or failed to be). */
  limitsKnown: boolean;
  upload: Progress | null;
  /** Whether there's something typed or picked, which a reload would lose. */
  onDrafted: (drafted: boolean) => void;
  /** Whether a send is under way, so the space isn't switched under it. */
  onBusy: (busy: boolean) => void;
  onTtl: (secs: number) => void;
  /** `bigFiles` go as chunks. */
  onSend: (items: ClipItem[], bigFiles?: File[]) => Promise<void>;
  /** "Send as link": the draft goes to a link instead. */
  onShareLink: (draft: Draft) => void;
  /** The link sheet is open: its own expiry rules, not the composer's. */
  linking: boolean;
  onError: (text: string) => void;
}) {
  const { text, files } = props.draft;
  const { onDraft } = props;
  const setText = (text: string) => onDraft((d) => ({ ...d, text }));
  const setFiles = (files: File[]) => onDraft((d) => ({ ...d, files }));
  const [busy, setBusy] = useState(false);
  const { onBusy } = props;
  useEffect(() => onBusy(busy), [busy, onBusy]);
  const shownImage = files.length === 1 && isImageMime(files[0].type) ? files[0] : null;
  const imageUrl = useObjectUrl(shownImage);
  const picker = useRef<HTMLInputElement>(null);
  /** Shared content to send on its own, once the limits are known. */
  const [sendShared, setSendShared] = useState(false);
  /** "Send as link" was tapped with nothing to send. */
  const [linkHint, setLinkHint] = useState(false);

  // Android "Share → YACS": the service worker left the content in a cache.
  useEffect(() => {
    if (!new URLSearchParams(location.search).has("shared")) return;
    history.replaceState(null, "", "/");
    (async () => {
      const cache = await caches.open("yacs-shared");
      const sharedText = await (await cache.match("/shared/text"))?.text();
      const sharedFiles: File[] = [];
      for (const request of await cache.keys()) {
        if (!new URL(request.url).pathname.startsWith("/shared/file/")) continue;
        const res = await cache.match(request);
        if (!res) continue;
        const name = decodeURIComponent(res.headers.get("x-yacs-name") ?? "") || "shared";
        const blob = await res.blob();
        sharedFiles.push(new File([blob], name, { type: blob.type }));
      }
      await caches.delete("yacs-shared");
      if (sharedText) setText(sharedText);
      if (sharedFiles.length) setFiles(sharedFiles);
      if ((sharedText || sharedFiles.length) && sendsShared()) setSendShared(true);
    })().catch(() => {});
  }, []);

  // Long-pressing the app icon → "Paste & send". Reading the clipboard needs
  // the page focused; where it's refused, the error says so and the button
  // is right there.
  useEffect(() => {
    if (!takeSendOnLaunch()) return;
    // Focus may come much later (another app was in front): by then the
    // clipboard holds something else, so it's too late to send.
    const send = () => performance.now() < SEND_ON_LAUNCH_MS && run(readClipboard, [], null);
    if (document.hasFocus()) {
      send();
      return;
    }
    window.addEventListener("focus", send, { once: true });
    return () => window.removeEventListener("focus", send);
    // Once, on the first render, like the share above.
  }, []);

  /** Sends `items`; `sent` is the draft they came from, if they did, which then goes. */
  const run = async (items: () => Promise<ClipItem[]>, bigFiles: File[], sent: Draft | null) => {
    setBusy(true);
    setSendShared(false); // sent by hand: a later draft mustn't go on its own
    try {
      const got = await items();
      if (got.length === 0 && bigFiles.length === 0) throw new Error("Nothing to send: the clipboard is empty.");
      await props.onSend(got, bigFiles);
      // Only what was sent: not a draft the clipboard went instead of, nor
      // text typed meanwhile, nor another space's draft.
      if (sent) onDraft((d) => (d.text === sent.text && d.files === sent.files ? EMPTY_DRAFT : d));
    } catch (e) {
      // Cancelled on purpose: the draft stays, ready to send again.
      if (!(e instanceof Cancelled)) props.onError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const total = files.reduce((sum, f) => sum + f.size, 0);
  const limit = props.config ? inlineFileLimit(props.config) : null;
  // Too big for the clip itself: the files go as chunks, if the relay takes them.
  const big = limit !== null && total > limit;
  const tooLarge = big && !props.config?.chunked;
  const overPlan = props.maxClipBytes !== null && total > props.maxClipBytes;
  // Until the relay's limits are known, it's unclear whether files go as chunks.
  const waiting = files.length > 0 && props.config === null;
  const drafted = text.trim() !== "" || files.length > 0;
  const { onDrafted } = props;
  useEffect(() => onDrafted(drafted), [drafted, onDrafted]);
  useEffect(() => {
    if (drafted) setLinkHint(false);
  }, [drafted]);
  const textItems = (): ClipItem[] => (text.trim() ? [{ Text: text }] : []);
  const sendDraft = () => {
    const sent = props.draft;
    return big
      ? run(async () => textItems(), files, sent)
      : run(async () => [...textItems(), ...(await fileItems(files))], [], sent);
  };
  const sendable = !busy && !tooLarge && !overPlan && !waiting;

  // Files need the relay's and the space's limits; text goes right away.
  const limitsKnown = !waiting && (files.length === 0 || props.limitsKnown);

  // "Send shared right away", once what decides how it goes is known. What
  // can't go (too big, say) stays as a draft, its error showing.
  useEffect(() => {
    if (!sendShared || !limitsKnown) return;
    setSendShared(false);
    if (sendable) void sendDraft();
    // Only when the shared content arrives or the limits do.
  }, [sendShared, limitsKnown]);
  return (
    <section className="card composer">
      {drafted ? (
        <>
          {imageUrl && <img className="draft-image" src={imageUrl} alt="" />}
          {files.length > 0 && !shownImage && (
            <ul className="draft-files">
              {files.map((f, i) => (
                <li key={i}>
                  <span className="file-name">{f.name}</span>
                  <span className="muted">{formatSize(f.size)}</span>
                </li>
              ))}
            </ul>
          )}
          {overPlan && (
            <p className="error small">
              {formatSize(total)} is more than this space takes per clip ({formatSize(props.maxClipBytes!)}).
            </p>
          )}
          {tooLarge && !overPlan && (
            <p className="error small">
              {formatSize(total)} is more than this relay takes per clip ({formatSize(limit!)}). Update the relay to
              send bigger files.
            </p>
          )}
          {props.upload ? (
            <TransferProgress verb="Sending" progress={props.upload}>
              Keep this screen open until the upload finishes.
            </TransferProgress>
          ) : (
            <button
              className="primary"
              disabled={!sendable}
              onClick={sendDraft}
            >
              {busy ? "Sending…" : "Send"}
            </button>
          )}
        </>
      ) : (
        <button className="primary" disabled={busy} onClick={() => run(readClipboard, [], null)}>
          {busy ? "Sending…" : "Paste & send clipboard"}
        </button>
      )}
      <textarea
        value={text}
        onChange={(e) => setText(e.target.value)}
        rows={drafted ? 4 : 2}
        placeholder="…or type something to send"
      />
      <div className="composer-row">
        <button className="ghost" onClick={() => picker.current?.click()} disabled={busy}>
          {files.length ? "Change files" : "Add files"}
        </button>
        <button
          className="ghost send-link"
          aria-disabled={!drafted}
          disabled={busy || waiting || props.upload !== null}
          onClick={() => (drafted ? props.onShareLink(props.draft) : setLinkHint(true))}
        >
          Send as link
        </button>
        {drafted && (
          <button
            className="ghost"
            disabled={busy}
            onClick={() => {
              setText("");
              setFiles([]);
            }}
          >
            Clear
          </button>
        )}
        {!props.linking && (
          <label className="ttl">
            Keep in this space for
            <select value={props.ttl} onChange={(e) => props.onTtl(Number(e.target.value))}>
              {props.ttlChoices.map((o) => (
                <option key={o.secs} value={o.secs}>
                  {o.label}
                </option>
              ))}
            </select>
          </label>
        )}
      </div>
      {linkHint && !drafted && (
        <p className="muted small" aria-hidden="true">
          Type or add something first.
        </p>
      )}
      <LiveStatus text={linkHint && !drafted ? "Type or add something first." : null} />
      <input
        ref={picker}
        type="file"
        multiple
        hidden
        onChange={(e) => {
          setFiles([...(e.target.files ?? [])]);
          e.target.value = "";
        }}
      />
    </section>
  );
}
