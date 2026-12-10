import { useState } from "react";
import { useDialog } from "../shared/useDialog";
import { type Stored, activeSpace, leaveSpace, renameSpace, saveDeviceName, session } from "../platform/stored";
import { downgradeSpace, premiumStatus, resetSpace, upgradeSpace } from "../platform/web";
import { PremiumPanel } from "../shared/Premium";
import type { ServerConfig, SpaceLimits } from "../shared/types";
import { desktopOs } from "./link";
import { DesktopAppHint, LegalLinks } from "./parts";
import { SEND_SHARED_KEY, sendsShared } from "./hooks";
import { SharedLinks } from "./SharedLinks";

export function SettingsSheet(props: {
  stored: Stored;
  config: ServerConfig | null;
  limits: SpaceLimits | null;
  /** A send is under way, into this space: no leaving or resetting it until it's done. */
  sending: boolean;
  onClose: () => void;
  onChange: (s: Stored) => void;
  onInvite: () => void;
  /** The space was reset: `next` has its new key. */
  onReset: (next: Stored) => void;
  /** Premium was added or removed: read the space's limits again. */
  onPlanChanged: () => void;
}) {
  const space = activeSpace(props.stored)!;
  const [resetting, setResetting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const reset = async () => {
    const question =
      `Reset “${space.name}”? Nobody can be taken out of a space, since every device in it has its key. ` +
      "Resetting gives it a new key and deletes its clips: every other device and person drops out, and you invite the ones you still want again." +
      (props.limits?.plan === "premium" ? " Premium moves to the new key." : "");
    if (!confirm(question)) return;
    setResetting(true);
    setError(null);
    try {
      props.onReset(await resetSpace(props.stored));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setResetting(false);
    }
  };
  const [name, setName] = useState(space.name);
  const [deviceName, setDeviceName] = useState(props.stored.deviceName);
  const [sendShared, setSendShared] = useState(sendsShared);
  const { onClose } = props;
  const sheet = useDialog(onClose);
  return (
    <div className="sheet-backdrop" onClick={onClose}>
      <div
        ref={sheet}
        tabIndex={-1}
        className="sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby="sheet-title"
        onClick={(e) => e.stopPropagation()}>
        <div className="sheet-head">
          <h2 id="sheet-title">Settings</h2>
          <button className="link" onClick={onClose}>
            Close
          </button>
        </div>
        <label>
          <span>Space name <span className="muted">only on this device</span></span>
          <input value={name} onChange={(e) => setName(e.target.value)} maxLength={64} />
        </label>
        <label>
          Device name
          <input value={deviceName} onChange={(e) => setDeviceName(e.target.value)} />
        </label>
        {/Android/i.test(navigator.userAgent) && (
          <label className="check">
            <input
              type="checkbox"
              checked={sendShared}
              onChange={(e) => setSendShared(e.target.checked)}
            />
            <span>
              Send shared content right away
              <span className="muted small"> Share → YACS sends it, without tapping Send first.</span>
            </span>
          </label>
        )}
        <button
          className="primary"
          onClick={() => {
            try {
              localStorage.setItem(SEND_SHARED_KEY, sendShared ? "1" : "0");
            } catch {}
            props.onChange(saveDeviceName(renameSpace(props.stored, name), deviceName));
            props.onClose();
          }}
        >
          Save
        </button>
        <div className="invite">
          <span>Invite a device</span>
          <p className="muted small">Shows a QR code and a code that add one device to this space.</p>
          <button type="button" onClick={props.onInvite}>
            Invite a device…
          </button>
        </div>
        {props.limits?.drops && <SharedLinks key={space.secret} session={session(props.stored)!} />}
        <PremiumPanel
          key={space.secret}
          limits={props.limits}
          available={!!props.config?.accounts?.premium}
          onChanged={props.onPlanChanged}
          actions={{
            status: (key) => premiumStatus(props.stored, key),
            upgrade: (key, from) => upgradeSpace(props.stored, key, from),
            downgrade: (key) => downgradeSpace(props.stored, key, null),
          }}
        />
        {desktopOs() ? (
          <DesktopAppHint />
        ) : (
          <p className="muted small">
            Install YACS: in Safari tap Share → Add to Home Screen; in Chrome use “Install app”. On Android, installed
            YACS shows up in the share sheet.
          </p>
        )}
        {error && <p className="error">{error}</p>}
        {props.sending && (
          <p className="muted small" id="settings-busy">
            Sending to {space.name}. Reset or leave it once it's sent.
          </p>
        )}
        <button
          className="ghost danger"
          onClick={reset}
          disabled={resetting || props.sending}
          aria-describedby={props.sending ? "settings-busy" : undefined}
        >
          {resetting ? "Resetting…" : "Reset this space…"}
        </button>
        <button
          className="ghost danger"
          disabled={props.sending}
          aria-describedby={props.sending ? "settings-busy" : undefined}
          onClick={() => {
            if (!confirm(`Leave “${space.name}”? To come back, you'll need an invite from one of its devices.`)) return;
            props.onChange(leaveSpace(props.stored));
          }}
        >
          Leave this space
        </button>
        <LegalLinks config={props.config} />
      </div>
    </div>
  );
}
