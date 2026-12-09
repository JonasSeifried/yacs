import { type FormEvent, useEffect, useRef, useState } from "react";
import { enterSpace, relayConfig } from "../platform/web";
import { DEFAULT_SPACE_NAME, type Stored } from "../platform/stored";
import type { ServerConfig } from "../shared/types";
import { type InviteLink, guessDeviceName, inviteLinkFromCode, looksLikeCode } from "./link";
import { canScan, qrDecoder } from "./qr";
import { DesktopAppHint, DeviceNameField, IosHomeScreenHint, LegalLinks, Screen } from "./parts";
import { errorText } from "./hooks";

/** This relay's settings, read once, before this device is in a space. */
function useRelayConfig(): ServerConfig | null {
  const [config, setConfig] = useState<ServerConfig | null>(null);
  useEffect(() => {
    relayConfig().then(setConfig, () => {});
  }, []);
  return config;
}

/**
 * The first screen without a space. Invite links skip it, so whoever sees it
 * most likely has no YACS anywhere yet: it asks that first.
 */
export function Welcome(props: { stored: Stored | null; onStarted: (s: Stored) => void; onLink: (l: InviteLink) => void }) {
  const relay = useRelayConfig();
  const [step, setStep] = useState<"choose" | "join" | "start">("choose");
  const [scanning, setScanning] = useState(false);
  const [pasted, setPasted] = useState("");
  const [token, setToken] = useState("");
  const [deviceName, setDeviceName] = useState(() => props.stored?.deviceName ?? guessDeviceName());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const isPublic = relay?.accounts?.public === true;

  const join = (e: FormEvent) => {
    e.preventDefault();
    if (looksLikeCode(pasted)) {
      setError(null);
      return props.onLink({ kind: "code", code: pasted.trim() });
    }
    const link = inviteLinkFromCode(pasted);
    if ("error" in link) return setError(link.error);
    setError(null);
    props.onLink(link);
  };
  const start = async () => {
    setBusy(true);
    setError(null);
    try {
      props.onStarted(await enterSpace(null, DEFAULT_SPACE_NAME, token, deviceName));
    } catch (e) {
      setError(errorText(e));
      setStep("start"); // with the details, to try again
      setBusy(false);
    }
  };
  // The free relay needs nothing more: one tap. Other relays may want their key.
  const chooseNew = () => (isPublic ? start() : (setError(null), setStep("start")));

  if (scanning) return <Scanner onLink={props.onLink} onCancel={() => setScanning(false)} />;

  if (step === "start") {
    return (
      <Screen>
        <form
          className="card pair"
          onSubmit={(e) => {
            e.preventDefault();
            start();
          }}
        >
          <h1>Start with this device</h1>
          <p className="muted">
            Your devices share clips through <b>{location.host}</b>, end-to-end encrypted. You'll add the others next.
            {isPublic && " It's free, for clips up to 10 MB kept up to an hour."}
          </p>
          {!isPublic && (
            <label>
              <span>Account key <span className="muted">if the relay has one</span></span>
              <input type="password" value={token} onChange={(e) => setToken(e.target.value)} autoCapitalize="none" autoComplete="off" />
            </label>
          )}
          <DeviceNameField value={deviceName} onChange={setDeviceName} />
          {error && <p className="error">{error}</p>}
          <button className="primary" disabled={busy}>
            {busy ? "Starting…" : "Continue"}
          </button>
          <button type="button" className="ghost" onClick={() => (setError(null), setStep("choose"))} disabled={busy}>
            Back
          </button>
        </form>
        <LegalLinks config={relay} />
      </Screen>
    );
  }

  if (step === "join") {
    return (
      <Screen>
        <form className="card pair" onSubmit={join}>
          <h1>Connect this device</h1>
          <p className="muted">
            On the device that has YACS, open <b>Settings → Invite a device</b>. Then{" "}
            {canScan() ? "scan the QR code it shows, or type its code here." : "type the code it shows here, or paste its invite link."}
          </p>
          <IosHomeScreenHint />
          {canScan() && (
            <button type="button" className="primary" onClick={() => setScanning(true)}>
              Scan QR code
            </button>
          )}
          <label>
            Code or invite link
            <input
              value={pasted}
              onChange={(e) => setPasted(e.target.value)}
              required
              autoCapitalize="none"
              autoCorrect="off"
              autoComplete="off"
              spellCheck={false}
              placeholder="7-tulip-apple"
            />
          </label>
          {error && <p className="error">{error}</p>}
          <button className={canScan() ? "" : "primary"}>Continue</button>
          <button type="button" className="ghost" onClick={() => (setError(null), setStep("choose"))}>
            Back
          </button>
        </form>
        <LegalLinks config={relay} />
      </Screen>
    );
  }

  return (
    <Screen>
      <DesktopAppHint>Or try it here in the browser first.</DesktopAppHint>
      <div className="card pair welcome">
        <h1>Welcome to YACS</h1>
        <p className="muted">Copy on one device, paste on another.</p>
        <IosHomeScreenHint />
        <button className="choice" onClick={chooseNew} disabled={busy}>
          <b>{busy ? "Starting…" : "I'm new to YACS"}</b>
          <span>Set it up here first, then add your other devices.</span>
        </button>
        <button className="choice" onClick={() => (setError(null), setStep("join"))} disabled={busy}>
          <b>I already use YACS on another device</b>
          <span>Connect this one with the QR code or code shown there.</span>
        </button>
        {error && <p className="error">{error}</p>}
      </div>
      <LegalLinks config={relay} />
    </Screen>
  );
}

function Scanner({ onLink, onCancel }: { onLink: (l: InviteLink) => void; onCancel: () => void }) {
  const video = useRef<HTMLVideoElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const onLinkRef = useRef(onLink);
  onLinkRef.current = onLink;

  useEffect(() => {
    let stopped = false;
    let stream: MediaStream | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    (async () => {
      try {
        const decode = await qrDecoder();
        stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: "environment" }, audio: false });
        const el = video.current;
        if (stopped || !el) return;
        el.srcObject = stream;
        await el.play();
        const tick = async () => {
          if (stopped) return;
          const code = await decode(el).catch(() => null);
          if (stopped) return;
          if (code) {
            const link = inviteLinkFromCode(code);
            if (!("error" in link)) return onLinkRef.current(link);
            setProblem(link.error);
          }
          timer = setTimeout(tick, 150);
        };
        tick();
      } catch (e) {
        if (!stopped) setError(cameraError(e));
      }
    })();
    return () => {
      stopped = true;
      clearTimeout(timer);
      for (const track of stream?.getTracks() ?? []) track.stop();
    };
  }, []);

  return (
    <Screen>
      <div className="card pair">
        <h1>Scan the QR code</h1>
        <p className="muted">On your computer: YACS → Settings → Invite a device.</p>
        {error ? (
          <p className="error">{error}</p>
        ) : (
          <video ref={video} className="scanner" playsInline muted autoPlay />
        )}
        {problem && !error && <p className="error">{problem}</p>}
        <button type="button" className="ghost" onClick={onCancel}>
          {error ? "Back" : "Cancel"}
        </button>
      </div>
    </Screen>
  );
}

function cameraError(e: unknown): string {
  const name = e instanceof DOMException ? e.name : "";
  if (name === "NotAllowedError") return "YACS isn't allowed to use the camera. Allow it in your browser's settings, or paste the invite link instead.";
  if (name === "NotFoundError" || name === "OverconstrainedError") return "No camera found. Paste the invite link instead.";
  return errorText(e);
}
