import { type KeyboardEvent, useEffect, useState } from "react";
import { platform } from "../platform";
import { acceleratorFromEvent, formatAccelerator } from "../shared/hotkey";
import type { Os } from "../shared/types";

export function HotkeyRecorder({ value, os, onChange }: { value: string; os: Os; onChange: (value: string) => void }) {
  const [recording, setRecording] = useState(false);
  const [hint, setHint] = useState<string | null>(null);

  // The global shortcut would swallow the current one before it gets here.
  useEffect(() => {
    if (!recording) return;
    platform.pauseHotkey();
    return () => void platform.resumeHotkey();
  }, [recording]);

  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    e.preventDefault();
    if (e.key === "Escape") {
      setRecording(false);
      setHint(null);
      return;
    }
    const accelerator = acceleratorFromEvent(e.nativeEvent);
    if (accelerator) {
      onChange(accelerator);
      setRecording(false);
      setHint(null);
    } else if (!["Shift", "Control", "Alt", "Meta"].includes(e.key)) {
      setHint(os === "macos" ? "Include ⌘, ⌃ or ⌥" : "Include Ctrl, Alt or Win");
    }
  };

  return (
    <div className="row">
      <button
        type="button"
        className={recording ? "recorder recording" : "recorder"}
        onClick={() => setRecording(true)}
        onKeyDown={onKeyDown}
        onBlur={() => setRecording(false)}
      >
        {recording ? (
          "Press a shortcut…"
        ) : (
          <>
            <span>{formatAccelerator(value, os)}</span>
            <span className="recorder-action">Change</span>
          </>
        )}
      </button>
      {recording && <span className="hint">{hint ?? "Esc to cancel"}</span>}
    </div>
  );
}
