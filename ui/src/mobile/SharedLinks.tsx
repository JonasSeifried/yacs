import { useCallback, useEffect, useState } from "react";
import { WebClient } from "../platform/web";
import { STOP_LINK_QUESTION, UNNAMED_LINK, linkDetail } from "../shared/plan";
import type { LinkView } from "../shared/types";
import type { Session } from "../platform/stored";
import { errorText } from "./hooks";

/**
 * The space's links ("Send as link"), from any of its devices, like the
 * desktop's Settings: how often each may still be opened and until when,
 * with Copy (from the link's note, which only the space's devices can open)
 * and Stop link. A used-up one stays a while, greyed, to say it was opened.
 */
export function SharedLinks(props: { session: Session }) {
  const [client] = useState(() => new WebClient(props.session));
  const [links, setLinks] = useState<LinkView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now);

  const load = useCallback(() => {
    setNow(Date.now());
    client.listLinks().then(
      (listed) => {
        setLinks(listed);
        setError(null);
      },
      (e) => setError(errorText(e)),
    );
  }, [client]);

  useEffect(() => {
    load();
    const timer = setInterval(load, 60_000);
    return () => clearInterval(timer);
  }, [load]);

  const copy = async (link: LinkView) => {
    if (!link.url) return;
    try {
      await navigator.clipboard.writeText(link.url);
      setCopied(link.channel);
      setTimeout(() => setCopied((c) => (c === link.channel ? null : c)), 1500);
    } catch {
      setError("Couldn't copy here (the clipboard needs HTTPS).");
    }
  };
  const stop = async (link: LinkView) => {
    if (!confirm(STOP_LINK_QUESTION)) return;
    try {
      await client.stopLink(link.channel);
      load();
    } catch (e) {
      setError(errorText(e));
    }
  };

  return (
    <div className="shared-links">
      <span>Shared links</span>
      {error && <p className="error small">{error}</p>}
      {links?.length === 0 && (
        <p className="muted small">No links right now. "Send as link" makes one for someone without YACS; it shows up here on every device in this space.</p>
      )}
      {!!links?.length && (
        <ul>
          {links.map((link) => {
            const used = link.usedUpAtMs !== null;
            return (
              <li key={link.channel} className={used ? "link-row used" : "link-row"}>
                <div className="link-text">
                  <span className="link-label">{link.label ?? UNNAMED_LINK}</span>
                  <span className="muted small">{linkDetail(link, now)}</span>
                </div>
                {!used && (
                  <div className="link-actions">
                    {link.url && (
                      <button type="button" className="ghost" onClick={() => copy(link)}>
                        {copied === link.channel ? "Copied" : "Copy"}
                      </button>
                    )}
                    <button type="button" className="ghost danger" onClick={() => stop(link)}>
                      Stop link
                    </button>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
