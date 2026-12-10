import { useCallback, useEffect, useRef, useState } from "react";
import { platform } from "../platform";
import { guessOs, modKey } from "../shared/hotkey";
import { STOP_LINK_QUESTION, UNNAMED_LINK, linkDetail } from "../shared/plan";
import type { LinkView } from "../shared/types";
import { pointerUsedLast } from "../shared/useDialog";
import { Confirm } from "./SpaceSettings";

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
  /** The link whose Stop link asked last, which has focus again once it's kept. */
  const [asked, setAsked] = useState<string | null>(null);
  /** Where focus goes once a link is stopped and its row is gone. */
  const heading = useRef<HTMLHeadingElement>(null);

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
    setAsked(null);
    heading.current?.focus();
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
        <h3 ref={heading} tabIndex={-1}>
          Shared links
        </h3>
        <p className="hint">
          No links right now. For someone without YACS: select a clip in YACS and press {modKey(guessOs(), "L")} to send it as a
          link, which they open in any browser.
        </p>
      </div>
    );
  }
  return (
    <div className="shared-links">
      <h3 ref={heading} tabIndex={-1}>
        Shared links
      </h3>
      {error && <p className="error">{error}</p>}
      <ul>
        {links?.map((link) => {
          const used = link.usedUpAtMs !== null;
          const label = link.label ?? UNNAMED_LINK;
          if (!used && stopping === link.channel) {
            const question = `stop-${link.channel}`;
            return (
              <li key={link.channel}>
                <Confirm labelledBy={question} onCancel={() => setStopping(null)}>
                  <p id={question}>
                    <strong>{label}</strong>: {STOP_LINK_QUESTION}
                  </p>
                  <div className="actions">
                    <button onClick={() => setStopping(null)}>
                      Keep
                    </button>
                    <button className="danger-fill" onClick={() => stop(link)}>
                      Stop link
                    </button>
                  </div>
                </Confirm>
              </li>
            );
          }
          return (
            <li key={link.channel} className={used ? "link-row used" : "link-row"}>
              <div className="link-text">
                <span className="link-label">{label}</span>
                <span className="hint">{linkDetail(link, now)}</span>
              </div>
              {!used && (
                <div className="actions">
                  {link.url && <button onClick={() => copy(link)}>{copied === link.channel ? "Copied" : "Copy"}</button>}
                  <button
                    className="danger"
                    autoFocus={asked === link.channel && !pointerUsedLast()}
                    onClick={() => {
                      setAsked(link.channel);
                      setStopping(link.channel);
                    }}
                  >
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
