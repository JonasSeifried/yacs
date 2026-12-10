import { type ReactNode, useState } from "react";
import { percentDone, phaseText, transferPhase } from "../shared/progress";
import { formatSize } from "../shared/time";
import type { ServerConfig } from "../shared/types";
import { type DesktopOs, desktopOs, isIosBrowserTab } from "./link";
import { type Progress } from "./hooks";

/** Set once "Not now" hides the desktop app hint on the home screen. */
const DESKTOP_HINT_KEY = "yacs.desktopHint";
const RELEASES = "https://github.com/JonasSeifried/yacs/releases/latest";
/** Fixed asset names (release.yml), so these always get the newest version. */
const DESKTOP_DOWNLOADS: Record<DesktopOs, { label: string; href: string }> = {
  macos: { label: "Download for macOS", href: `${RELEASES}/download/YACS-macos.dmg` },
  windows: { label: "Download for Windows", href: `${RELEASES}/download/YACS-windows-setup.exe` },
  // AppImage, .deb or .rpm: the release page lets people pick.
  linux: { label: "Downloads for Linux", href: RELEASES },
};
/** The relay's privacy policy and imprint, if it has them. */
export function LegalLinks({ config }: { config: ServerConfig | null }) {
  if (!config?.legal) return null;
  return (
    <p className="legal muted small">
      <a href="/privacy" target="_blank" rel="noreferrer">
        Privacy
      </a>
      {" · "}
      <a href="/imprint" target="_blank" rel="noreferrer">
        Imprint
      </a>
    </p>
  );
}

export function DeviceNameField(props: { value: string; onChange: (value: string) => void }) {
  return (
    <label>
      <span>Device name <span className="muted">shown to your other devices</span></span>
      <input value={props.value} onChange={(e) => props.onChange(e.target.value)} required />
    </label>
  );
}

/**
 * In a computer's browser, points to the desktop app, which does what a
 * browser can't: a shortcut that opens it over any app, and every clipboard
 * format (files, RTF). `dismissible` adds "Not now", remembered.
 */
export function DesktopAppHint(props: { dismissible?: boolean; children?: ReactNode }) {
  const os = desktopOs();
  const [dismissed, setDismissed] = useState(
    () => props.dismissible === true && localStorage.getItem(DESKTOP_HINT_KEY) === "hidden",
  );
  if (!os || dismissed) return null;
  const download = DESKTOP_DOWNLOADS[os];
  return (
    <div className="card desktop-hint">
      <p>
        <b>On a computer, YACS works best as an app.</b> A shortcut opens it over whatever you're doing, and it sends
        and copies your clipboard with every format, files included.
      </p>
      {props.children && <p className="muted">{props.children}</p>}
      <div className="desktop-hint-actions">
        <a className="button primary" href={download.href}>
          {download.label}
        </a>
        {props.dismissible && (
          <button
            className="ghost"
            onClick={() => {
              localStorage.setItem(DESKTOP_HINT_KEY, "hidden");
              setDismissed(true);
            }}
          >
            Not now
          </button>
        )}
      </div>
    </div>
  );
}

/** Joining in an iPhone browser tab doesn't carry over to the home screen app. */
export function IosHomeScreenHint() {
  if (!isIosBrowserTab()) return null;
  return (
    <p className="muted small">
      Want YACS on your home screen? Add it there first (Share → Add to Home Screen) and continue from inside it: the
      home screen app doesn't share anything with the browser.
    </p>
  );
}

export function Screen({ children }: { children: ReactNode }) {
  return <main className="screen">{children}</main>;
}

export function TransferProgress(props: { verb: string; progress: Progress; children: ReactNode }) {
  const { done, total, cancel } = props.progress;
  const starting = transferPhase(done, total) === "starting";
  return (
    <div className="transfer">
      <div className="transfer-text">
        <span>
          {props.verb} · {phaseText(done, total)}
        </span>
        {total > 0 && (
          <span className="muted">
            {formatSize(done)} of {formatSize(total)}
          </span>
        )}
        <button className="link" onClick={cancel}>
          Cancel
        </button>
      </div>
      <div className="transfer-track">
        {/* Before any byte moves: connecting, encrypting the first chunk. */}
        <div className={starting ? "transfer-fill indeterminate" : "transfer-fill"} style={starting ? undefined : { width: `${percentDone(done, total)}%` }} />
      </div>
      <p className="muted small">{props.children}</p>
    </div>
  );
}

export function CopyIcon() {
  return (
    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="9" y="9" width="12" height="12" rx="2" />
      <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
    </svg>
  );
}

export function GearIcon() {
  return (
    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
    </svg>
  );
}
