import { useCallback, useEffect, useRef, useState } from "react";
import { LiveStatus } from "../shared/LiveStatus";
import { platform } from "../platform";
import { isPublicRelay } from "../shared/plan";
import type { CodeEvent, Invite } from "../shared/types";
import { started } from "./shared";

/** `open`: show an invite right away (the Invite… button). */
export function InviteDevice({ space, relay, open = false }: { space: string; relay: string; open?: boolean }) {
  /** Right after starting the space: the other devices come next. */
  const [first] = useState(() => started.here);
  const [openNow] = useState(() => open);
  const [invite, setInvite] = useState<Invite | null>(null);
  /** Who joined, once someone did: with the link (null) or the code (their device name). */
  const [joined, setJoined] = useState<{ device: string | null } | null>(null);
  const [code, setCode] = useState<CodeEvent | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  /** The link went somewhere (copied), so it has to stay valid. */
  const shared = useRef(false);
  const current = useRef<Invite | null>(null);
  current.current = invite;

  /** A link only this screen showed needn't stay on the relay once it's done with. */
  const retire = useCallback(() => {
    const shown = current.current;
    if (shown && !shared.current) platform.revokeInvite(space, shown.slot).catch(() => {});
    platform.stopCode();
  }, [space]);

  const hide = useCallback(() => {
    retire();
    setInvite(null);
    setJoined(null);
    setCode(null);
  }, [retire]);

  // Don't leave the invite on screen, or its code open, when the window is hidden.
  useEffect(() => {
    const onVisibility = () => document.visibilityState === "hidden" && hide();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      retire();
    };
  }, [hide, retire]);

  // Codes can arrive as soon as they're started: listen all along.
  useEffect(() => {
    const codes = platform.onInviteCode((event) => {
      if (event.kind === "joined") {
        setJoined({ device: event.device });
        retire();
      } else setCode(event);
    });
    return () => void codes.then((u) => u());
  }, [retire]);

  // Live updates listen to this space while its invite shows, even when
  // Spotlight shows another one.
  useEffect(() => {
    if (!invite) return;
    platform.watchInvites(space).catch(() => {});
    return () => void platform.watchInvites(null).catch(() => {});
  }, [invite, space]);

  // The relay says when the link on screen was used.
  useEffect(() => {
    if (!invite || joined) return;
    const used = platform.onInviteUsed((slot) => {
      if (slot !== invite.slot) return;
      setJoined({ device: null });
      platform.stopCode();
    });
    return () => void used.then((u) => u());
  }, [invite, joined]);

  const show = useCallback(async () => {
    setBusy(true);
    setError(null);
    retire();
    try {
      shared.current = false;
      setInvite(await platform.invite(space));
      setJoined(null);
      setCode(null);
      await platform.startCode(space);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [space, retire]);

  useEffect(() => {
    started.here = false;
    if (first || openNow) show();
  }, [first, openNow, show]);

  if (!invite) {
    return (
      <div className="pair-device">
        <p className="hint">
          Makes a one-time invite: a QR code for a phone's camera, a link to paste on another computer or into{" "}
          <code>yacs join</code> on a server, and a code to type.
        </p>
        {error && <p className="error">{error}</p>}
        <button onClick={show} disabled={busy}>
          {busy ? "Making an invite…" : "Invite a device…"}
        </button>
      </div>
    );
  }
  if (joined) {
    return (
      <div className="pair-device">
        <p className="paired">
          <span className="dot" /> {joined.device ? `${joined.device} joined.` : "The invite was used: a device joined."}
        </p>
        <p className="hint">
          Try it: send something from {joined.device ?? "there"}, and it shows up in YACS here.
        </p>
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button onClick={show} disabled={busy}>
            {busy ? "Making an invite…" : "Invite another device…"}
          </button>
          <button onClick={hide}>Done</button>
        </div>
      </div>
    );
  }
  return (
    <div className="pair-device">
      {first && <p className="next-step">Now add your other devices.</p>}
      <img className="qr" src={invite.qr} alt="Invite QR code" />
      {invite.warning && <p className="error">{invite.warning}</p>}
      <ul className="add-steps">
        <li>
          <strong>Phone or tablet:</strong> scan the QR code with the camera. On iPhone or iPad, first add YACS to the
          home screen (open {new URL(relay).host} in Safari, Share → Add to Home Screen), open it and scan from there.
        </li>
        <li>
          <strong>Another computer:</strong> get YACS at yacs.jonasseifried.com, choose “I already use YACS on another
          device” and type the code below, or paste the link.
        </li>
        <li>
          <strong>Server or terminal</strong>, e.g. over SSH: install the <code>yacs</code> command there, run{" "}
          <code>yacs join</code> and type the code.
        </li>
      </ul>
      <p className="hint">
        The QR code and link work once, within 24 hours: whoever opens them first joins your space, so send the link
        only to the device you mean.
      </p>
      <div className="actions">
        <button
          onClick={async () => {
            await navigator.clipboard.writeText(invite.url);
            shared.current = true;
            setCopied(true);
            setTimeout(() => setCopied(false), 1500);
          }}
        >
          {copied ? "Copied" : "Copy link"}
        </button>
        <button onClick={hide}>Hide</button>
      </div>
      <LiveStatus text={copied ? "Link copied" : null} />
      {code?.kind === "code" && (
        <>
          <p className="divider">or type this code on the other device</p>
          <p className="code mono">{code.code}</p>
          <p className="hint">
            {code.replaced && "Someone typed a wrong code, so here's a new one. "}
            Works while this window is open.
            {!isPublicRelay(relay) && ` The other device also needs the relay: ${relay}`}
          </p>
        </>
      )}
      {code?.kind === "failed" && <p className="hint">No code this time: {code.error}</p>}
    </div>
  );
}
