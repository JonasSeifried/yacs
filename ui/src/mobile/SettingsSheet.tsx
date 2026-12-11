import { useState } from "react";
import { useDialog } from "../shared/useDialog";
import { type Stored, activeSpace, leaveSpace, renameSpace, saveDeviceName, session } from "../platform/stored";
import { downgradeSpace, premiumStatus, upgradeSpace } from "../platform/web";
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
  /** A send is under way, into this space: no leaving it until it's done. */
  sending: boolean;
  onClose: () => void;
  onChange: (s: Stored) => void;
  onInvite: () => void;
  /** Premium was added or removed: read the space's limits again. */
  onPlanChanged: () => void;
}) {
  const space = activeSpace(props.stored)!;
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
        <p className="muted small">Nobody can be taken out of a space, since every device in it has its key. To leave someone out, start a new space, invite the others to it and leave this one; its clips expire on their own.</p>
        {props.sending && (
          <p className="muted small" id="settings-busy">
            Sending to {space.name}. Leave it once it's sent.
          </p>
        )}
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
