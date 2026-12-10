import { type FormEvent, useEffect, useRef, useState } from "react";
import { LiveStatus } from "../shared/LiveStatus";
import { platform } from "../platform";
import { ttlChoices } from "../shared/time";
import type { ManualShortcut, Preferences, Status } from "../shared/types";
import { NAME_SAVE_MS } from "./shared";
import { HotkeyRecorder } from "./HotkeyRecorder";

/**
 * Each change saves right away (the device name once typing pauses), so
 * closing the window never leaves a change unsaved that looks applied.
 */
export function PreferencesForm({ status, maxTtlSecs }: { status: Status; maxTtlSecs: number | undefined }) {
  const fromStatus = (s: Status): Preferences => ({
    deviceName: s.deviceName,
    hotkey: s.hotkey,
    ignoreHotkeyInFullscreen: s.ignoreHotkeyInFullscreen,
    hideAfterUse: s.hideAfterUse,
    defaultTtlSecs: s.defaultTtlSecs,
    autostart: s.autostart,
  });
  const [prefs, setPrefs] = useState(() => fromStatus(status));
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const savedTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const nameTimer = useRef<ReturnType<typeof setTimeout>>(undefined);

  // Spotlight's dropdown also changes the default expiry.
  useEffect(() => {
    setPrefs((p) => ({ ...p, defaultTtlSecs: status.defaultTtlSecs }));
  }, [status.defaultTtlSecs]);

  /** Resolves to whether it saved. */
  const save = async (next: Preferences) => {
    clearTimeout(nameTimer.current);
    nameTimer.current = undefined;
    if (!next.deviceName.trim()) {
      setError("The device name can't be empty.");
      return false;
    }
    setError(null);
    try {
      await platform.savePreferences(next);
      setSaved(true);
      clearTimeout(savedTimer.current);
      savedTimer.current = setTimeout(() => setSaved(false), 1500);
      return true;
    } catch (e) {
      setError(String(e));
      return false;
    }
  };
  const set = <K extends keyof Preferences>(key: K, value: Preferences[K]) => {
    const next = { ...prefs, [key]: value };
    setPrefs(next);
    setSaved(false);
    if (key === "deviceName") {
      clearTimeout(nameTimer.current);
      nameTimer.current = setTimeout(() => save(next), NAME_SAVE_MS);
    } else {
      // A shortcut that's taken, say: show what's really in effect.
      save(next).then((ok) => ok || setPrefs((p) => ({ ...p, [key]: fromStatus(status)[key] })));
    }
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    save(prefs);
  };

  const options = ttlChoices(prefs.defaultTtlSecs, maxTtlSecs);

  return (
    <form onSubmit={submit} noValidate>
      <label>
        Device name <span className="optional">shown to your other devices</span>
        <input
          required
          spellCheck={false}
          autoCorrect="off"
          value={prefs.deviceName}
          onChange={(e) => set("deviceName", e.target.value)}
          onBlur={() => nameTimer.current && save(prefs)}
        />
      </label>
      {status.manualShortcut ? (
        <ManualShortcutHelp shortcut={status.manualShortcut} />
      ) : (
        // Not a <label>: a click anywhere in one clicks the recorder, which
        // would start recording again.
        <div className="field" role="group" aria-labelledby="hotkey-label">
          <span id="hotkey-label">Shortcut to open YACS</span>
          <HotkeyRecorder value={prefs.hotkey} os={status.os} onChange={(v) => set("hotkey", v)} />
          {status.hotkeyError && <span className="error">{status.hotkeyError}</span>}
        </div>
      )}
      {status.os === "windows" && (
        <label className="check">
          <input
            type="checkbox"
            checked={prefs.ignoreHotkeyInFullscreen}
            onChange={(e) => set("ignoreHotkeyInFullscreen", e.target.checked)}
          />
          Ignore the shortcut while a full-screen app is in front, like a game
        </label>
      )}
      <label className="check">
        <input type="checkbox" checked={prefs.hideAfterUse} onChange={(e) => set("hideAfterUse", e.target.checked)} />
        Hide YACS after copying or sending a clip
      </label>
      <label>
        Default expiry for sent clips
        <select value={prefs.defaultTtlSecs} onChange={(e) => set("defaultTtlSecs", Number(e.target.value))}>
          {options.map((o) => (
            <option key={o.secs} value={o.secs}>
              {o.label}
            </option>
          ))}
        </select>
      </label>
      <label className="check">
        <input type="checkbox" checked={prefs.autostart} onChange={(e) => set("autostart", e.target.checked)} />
        Launch YACS at login
      </label>
      {error && <p className="error">{error}</p>}
      <p className="hint autosave" role="status">
        {saved ? <span className="saved">Saved</span> : "Changes save automatically."}
      </p>
    </form>
  );
}

/** For tiling compositors, the config line to add; other desktops take the bare command. */
function configLine({ command, desktop }: ManualShortcut) {
  if (desktop === "hyprland")
    return { file: "~/.config/hypr/hyprland.conf", line: `bind = CTRL SHIFT, space, exec, ${command}` };
  if (desktop === "sway") return { file: "~/.config/sway/config", line: `bindsym Ctrl+Shift+space exec ${command}` };
  return null;
}

/**
 * Wayland doesn't let apps grab global shortcuts, so instead of the recorder
 * Settings shows how to bind `--toggle` on the desktop it detected.
 */
function ManualShortcutHelp({ shortcut }: { shortcut: ManualShortcut }) {
  const [copied, setCopied] = useState(false);
  const config = configLine(shortcut);
  const text = config?.line ?? shortcut.command;
  const copy = async () => {
    await navigator.clipboard.writeText(text);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  return (
    <div className="notice">
      <strong>Shortcut to open YACS</strong>
      <p>
        Wayland doesn't let apps set their own global shortcuts.{" "}
        {config ? (
          <>
            Add this line to <code>{config.file}</code>:
          </>
        ) : (
          "Add one in your desktop's settings that runs:"
        )}
      </p>
      <div className="row">
        <code className="command">
          {/* Browsers break lines after hyphens, which would split the flag. */}
          {text.replace(/--toggle$/, "")}
          <span className="nowrap">--toggle</span>
        </code>
        <button type="button" onClick={copy}>
          {copied ? "Copied" : "Copy"}
        </button>
      </div>
      <LiveStatus text={copied ? "Copied" : null} />
      {shortcut.desktop === "gnome" && (
        <p>
          In Settings → Keyboard → View and Customize Shortcuts → Custom Shortcuts, click <b>Add Shortcut</b>, name it
          YACS, paste the command, and press a shortcut such as Ctrl+Shift+Space.
        </p>
      )}
      {shortcut.desktop === "kde" && (
        <p>
          In System Settings → Keyboard → Shortcuts, click <b>Add New</b> → <b>Command or Script</b>, paste the command,
          then set a shortcut such as Ctrl+Shift+Space.
        </p>
      )}
      {shortcut.desktop === "sway" && <p>Then reload sway (Mod+Shift+C).</p>}
      {shortcut.desktop === "other" && (
        <p>
          Look for custom or application shortcuts in your desktop's keyboard settings, and paste the command there.
        </p>
      )}
      {shortcut.appimage && <p className="hint">If you move the AppImage, update the path in the shortcut.</p>}
    </div>
  );
}
