import { useState } from "react";
import { useDialog } from "../shared/useDialog";
import { LiveStatus } from "../shared/LiveStatus";
import { type SharedLink, qrCode } from "../platform/web";
import { type DropChoices, downloadTimes } from "../shared/plan";
import { formatLeft, formatSize, formatWhen } from "../shared/time";
import { TransferProgress } from "./parts";
import { type Progress, errorText, useTransfer } from "./hooks";

/**
 * "Send as link": how many downloads and for how long, then the link to
 * hand out, for someone without YACS. `make` uploads what's being shared.
 */
export function ShareLinkSheet(props: {
  /** What's shared, for the title: "notes.txt", "Text". */
  what: string;
  /** Its size, to warn when it's over the plan's link size. */
  size: number;
  choices: DropChoices;
  make: (downloads: number, ttlSecs: number, onProgress: (done: number, total: number) => void, signal: AbortSignal) => Promise<SharedLink>;
  /** `made`: a link was made (the draft can go). */
  onClose: (made: boolean) => void;
}) {
  const { choices } = props;
  const [downloads, setDownloads] = useState(choices.defaultDownloads);
  const [ttl, setTtl] = useState(choices.defaultTtlSecs);
  const [upload, setUpload] = useState<Progress | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [link, setLink] = useState<(SharedLink & { qr: string | null }) | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  useTransfer(upload !== null);
  const max = choices.limits.max_bytes;
  const tooBig = max !== undefined && props.size > max;

  const { onClose } = props;
  const sheet = useDialog(busy ? undefined : () => onClose(link !== null));

  const make = async () => {
    const controller = new AbortController();
    setBusy(true);
    setError(null);
    setUpload({ done: 0, total: props.size, cancel: () => controller.abort() });
    try {
      const made = await props.make(downloads, ttl, (done, total) => setUpload((u) => u && { ...u, done, total }), controller.signal);
      setLink({ ...made, qr: await qrCode(made.url).catch(() => null) });
    } catch (e) {
      setError(controller.signal.aborted ? null : errorText(e));
    } finally {
      setUpload(null);
      setBusy(false);
    }
  };
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(link!.url);
      setStatus("Copied. Send it to whoever it's for.");
    } catch {
      setStatus("Couldn't copy here (the clipboard needs HTTPS).");
    }
  };
  const share = async () => {
    try {
      await navigator.share({ title: props.what, url: link!.url });
    } catch (e) {
      if (!(e instanceof DOMException && e.name === "AbortError")) setStatus(errorText(e));
    }
  };

  return (
    <div className="sheet-backdrop" onClick={() => !busy && onClose(link !== null)}>
      <div ref={sheet} tabIndex={-1} className="sheet share-link" role="dialog" aria-modal="true" aria-labelledby="share-title" onClick={(e) => e.stopPropagation()}>
        <div className="sheet-head">
          <h2 id="share-title">{link ? "Link ready" : "Send as link"}</h2>
          <button className="link" onClick={() => onClose(link !== null)} disabled={busy}>
            {link ? "Done" : "Cancel"}
          </button>
        </div>
        {link ? (
          <>
            {link.qr && (
              <div className="qr-frame">
                <img className="qr" src={link.qr} alt="Link QR code" />
              </div>
            )}
            <p className="link-url">{link.url}</p>
            <p className="muted small">
              Whoever has this link can open it {downloadTimes(link.downloads)}, until{" "}
              {formatWhen(link.expiresAtMs, Date.now())} (for another {formatLeft(link.expiresAtMs - Date.now())}). It's
              end-to-end encrypted: the relay can't see what's in it.
            </p>
            <div className="row">
              {"share" in navigator && (
                <button className="primary" onClick={share}>
                  Share link
                </button>
              )}
              <button className={"share" in navigator ? "ghost" : "primary"} onClick={copy}>
                Copy link
              </button>
            </div>
            {status && <p className="muted small">{status}</p>}
            <LiveStatus text={status} />
          </>
        ) : (
          <>
            <p>
              <b>{props.what}</b> <span className="muted">· {formatSize(props.size)}</span>
            </p>
            <p className="muted small">
              For someone without YACS: they open the link in any browser. Your other devices see the link in Settings.
            </p>
            <div className="share-terms">
              <label>
                Can be opened
                <select value={downloads} onChange={(e) => setDownloads(Number(e.target.value))} disabled={busy}>
                  {choices.downloads.map((n) => (
                    <option key={n} value={n}>
                      {n === 1 ? "Once" : `${n} times`}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                Works for
                <select value={ttl} onChange={(e) => setTtl(Number(e.target.value))} disabled={busy}>
                  {choices.ttls.map((o) => (
                    <option key={o.secs} value={o.secs}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            {tooBig && <p className="error small">Links on this space take up to {formatSize(max!)}.</p>}
            {error && <p className="error small">{error}</p>}
            {upload && upload.total > 256 * 1024 ? (
              <TransferProgress verb="Uploading" progress={upload}>
                Keep this screen open until the upload finishes.
              </TransferProgress>
            ) : (
              <button className="primary" onClick={make} disabled={busy || tooBig}>
                {busy ? "Creating the link…" : "Create link"}
              </button>
            )}
          </>
        )}
      </div>
    </div>
  );
}
