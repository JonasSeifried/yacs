import { useCallback, useEffect, useState } from "react";
import { platform } from "../platform";
import { guessOs, modKey } from "../shared/hotkey";
import { STOP_LINK_QUESTION, UNNAMED_LINK, linkDetail } from "../shared/plan";
import type { LinkView } from "../shared/types";

/**
 * The space's links ("Send as link"), from any of its devices: how often
 * each may still be opened and until when, with Copy (from the link's note,
 * which only the space's devices can open) and Stop link. A used-up one
 * stays a while, greyed, to say it was opened.
 */
export function SharedLinks({ space }: { space: string }) {
  const [links, setLinks] = useState<LinkView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now);
  /** Asked inline rather than with confirm(), which webviews show as a bare browser dialog. */
  const [stopping, setStopping] = useState<string | null>(null);

  const load = useCallback(() => {
    setNow(Date.now());
    platform.listLinks(space).then(
      (listed) => {
        setLinks(listed);
        setError(null);
      },
      (e) => setError(String(e)),
    );
  }, [space]);

  useEffect(() => {
    load();
    const timer = setInterval(load, 60_000);
    const unlisten = [
      platform.onLinksChanged((changed) => changed === space && load()),
      platform.onSettingsShown(load),
    ];
    return () => {
      clearInterval(timer);
      for (const u of unlisten) u.then((off) => off());
    };
  }, [load, space]);

  const copy = async (link: LinkView) => {
    if (!link.url) return;
    try {
      await platform.copyLink(link.url);
      setCopied(link.channel);
      setTimeout(() => setCopied((c) => (c === link.channel ? null : c)), 1500);
    } catch (e) {
      setError(String(e));
    }
  };
  const stop = async (link: LinkView) => {
    setStopping(null);
    try {
      await platform.revokeLink(space, link.channel);
      load();
    } catch (e) {
      setError(String(e));
    }
  };

  if (!links?.length && !error) {
    return (
      <div className="shared-links">
        <h3>Shared links</h3>
        <p className="hint">
          None open. For someone without YACS: select a clip in YACS and press {modKey(guessOs(), "L")} to send it as a
          link, which they open in any browser.
        </p>
      </div>
    );
  }
  return (
    <div className="shared-links">
      <h3>Shared links</h3>
      {error && <p className="error">{error}</p>}
      <ul>
        {links?.map((link) => {
          const used = link.usedUpAtMs !== null;
          return (
            <li key={link.channel} className={used ? "link-row used" : "link-row"}>
              <div className="link-text">
                <span className="link-label">{link.label ?? UNNAMED_LINK}</span>
                <span className="hint">{stopping === link.channel ? STOP_LINK_QUESTION : linkDetail(link, now)}</span>
              </div>
              {!used && stopping === link.channel && (
                <div className="actions">
                  <button onClick={() => setStopping(null)}>Keep</button>
                  <button className="danger" onClick={() => stop(link)}>
                    Stop link
                  </button>
                </div>
              )}
              {!used && stopping !== link.channel && (
                <div className="actions">
                  {link.url && <button onClick={() => copy(link)}>{copied === link.channel ? "Copied" : "Copy"}</button>}
                  <button className="danger" onClick={() => setStopping(link.channel)}>
                    Stop link
                  </button>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
