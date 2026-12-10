import { useEffect, useRef, useState } from "react";
import { LiveStatus } from "../shared/LiveStatus";
import { CodesUnsupported, WebClient, qrCode } from "../platform/web";
import { PUBLIC_RELAY } from "../shared/plan";
import { inviteUrl } from "./link";
import { Screen } from "./parts";
import { errorText } from "./hooks";

type Joined = { device: string | null };

/**
 * Adds devices to the space: a QR code (a one-time invite link) for a phone
 * or tablet, and a code to type on a computer, until one of them is used.
 * `first`: right after starting the space, as the next step of setting up.
 */
export function AddDevices(props: { client: WebClient; spaceName: string; first: boolean; onJoined: () => void; onDone: () => void }) {
  const { client, spaceName } = props;
  /** Each round shows a new invite, e.g. for the next device. */
  const [round, setRound] = useState(0);
  const [invite, setInvite] = useState<{ url: string; qr: string } | null>(null);
  const [code, setCode] = useState<{ code: string; replaced: boolean } | null>(null);
  const [codeError, setCodeError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [joined, setJoined] = useState<Joined | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  /** The link went somewhere (shared, copied), so it has to stay valid. */
  const shared = useRef(false);
  const onJoinedRef = useRef(props.onJoined);
  onJoinedRef.current = props.onJoined;
  const ownRelay = location.origin !== PUBLIC_RELAY;

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    let slot: string | null = null;
    let done = false;
    let linkUsed = false;
    const finish = (who: Joined) => {
      if (done) return;
      done = true;
      linkUsed = who.device === null;
      setJoined(who);
      onJoinedRef.current();
      controller.abort(); // stops the code and the live connection
    };
    shared.current = false;
    setInvite(null);
    setCode(null);
    setCodeError(null);
    setError(null);
    setJoined(null);
    setStatus(null);

    (async () => {
      try {
        const made = await client.invite(spaceName);
        if (signal.aborted) return client.revokeInvite(made.slot);
        slot = made.slot;
        const url = inviteUrl(made.secret);
        setInvite({ url, qr: await qrCode(url) });
      } catch (e) {
        if (!signal.aborted) setError(errorText(e));
        return;
      }
      // The relay says when someone took the link.
      client
        .listen(signal, () => {}, (event) => event.type === "invite_used" && event.slot === slot && finish({ device: null }))
        .catch(() => {});
    })();

    client
      .showCodes(spaceName, (next, replaced) => setCode({ code: next, replaced }), signal)
      .then((device) => finish({ device }))
      .catch((e) => {
        if (signal.aborted) return;
        setCode(null);
        setCodeError(e instanceof CodesUnsupported ? null : errorText(e));
      });

    return () => {
      controller.abort();
      // A link only this screen showed needn't stay on the relay.
      if (slot && !linkUsed && !shared.current) client.revokeInvite(slot);
    };
  }, [client, spaceName, round]);

  // A phone may drop the connection while YACS is in the background.
  useEffect(() => {
    if (!codeError) return;
    const onVisible = () => document.visibilityState === "visible" && setRound((r) => r + 1);
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, [codeError]);

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(invite!.url);
      shared.current = true;
      setStatus("Copied. Paste it on the other device, into YACS or its browser.");
    } catch {
      setStatus("Couldn't copy here (the clipboard needs HTTPS).");
    }
  };
  const share = async () => {
    try {
      shared.current = true;
      await navigator.share({ title: `Join “${spaceName}” in YACS`, url: invite!.url });
    } catch (e) {
      if (!(e instanceof DOMException && e.name === "AbortError")) setStatus(errorText(e));
    }
  };

  if (joined) {
    return (
      <Screen>
        <div className="card pair">
          <h1>
            <span className="joined-dot" aria-hidden="true" /> {joined.device ? `${joined.device} joined` : "A device joined"}
          </h1>
          <p className="muted">
            Try it: send something from {joined.device ?? "there"}, and it shows up here.
          </p>
          <button className="primary" onClick={props.onDone}>
            Done
          </button>
          <button className="ghost" onClick={() => setRound((r) => r + 1)}>
            Add another device
          </button>
        </div>
      </Screen>
    );
  }

  return (
    <Screen>
      <div className="card pair add-devices">
        <h1>{props.first ? "Now add your other devices" : "Add a device"}</h1>
        {error ? (
          <p className="error">{error}</p>
        ) : (
          <>
            <div className="qr-frame">{invite ? <img className="qr" src={invite.qr} alt="Invite QR code" /> : <span className="muted">Making an invite…</span>}</div>
            {code && (
              <p className="code-line">
                <span className="muted">Code</span> <span className="code">{code.code}</span>
              </p>
            )}
            {code?.replaced && <p className="muted small center-text">Someone typed a wrong code, so here's a new one.</p>}
            <ul className="add-steps">
              <li>
                <b>Phone or tablet:</b> scan the QR code with the camera.{" "}
                <span className="muted">
                  iPhone and iPad: first add YACS to the home screen (in Safari, Share → Add to Home Screen), open it, choose
                  “I already use YACS…” and scan from there.
                </span>
              </li>
              <li>
                <b>Computer:</b> get YACS at <b>yacs.jonasseifried.com</b>, choose “I already use YACS on another device”
                and type {code ? "the code" : "or paste the link"}.
                {ownRelay && code && (
                  <span className="muted"> The code is for your own relay, {location.origin}: choose that there.</span>
                )}
              </li>
              <li>
                <b>Server or terminal</b>, e.g. over SSH:{" "}
                <a href="https://github.com/JonasSeifried/yacs#command-line" target="_blank" rel="noreferrer">
                  install the <code>yacs</code> command
                </a>
                , run <code>yacs join</code> and type the code.
              </li>
            </ul>
            {codeError && <p className="muted small">No code this time: {codeError}</p>}
            <p className="muted small">
              The QR code works once, within 24 hours{code ? "; the code while this screen is open" : ""}.
            </p>
            {invite && (
              <div className="row">
                {"share" in navigator && (
                  <button type="button" className="ghost" onClick={share}>
                    Share link
                  </button>
                )}
                <button type="button" className="ghost" onClick={copy}>
                  Copy link
                </button>
              </div>
            )}
            {status && <p className="muted small">{status}</p>}
            <LiveStatus text={status} />
            <p className="waiting muted small">Waiting for a device…</p>
          </>
        )}
        <button className="ghost" onClick={props.onDone}>
          {props.first ? "Skip for now" : "Cancel"}
        </button>
      </div>
    </Screen>
  );
}
