import { useEffect, useRef, useState } from "react";
import { platform } from "../platform";
import { describeLimits, isPublicRelay } from "../shared/plan";
import type { SpaceLimits, SpaceStatus } from "../shared/types";
import { NAME_SAVE_MS } from "./shared";
import { InviteDevice } from "./InviteDevice";

export function SpaceSettings({ space, limits }: { space: SpaceStatus; limits: SpaceLimits | null }) {
  const [error, setError] = useState<string | null>(null);
  /** Asked here rather than with confirm(), which webviews show as a bare browser dialog. */
  const [confirming, setConfirming] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const leave = async () => {
    setLeaving(true);
    try {
      await platform.leaveSpace(space.id);
    } catch (e) {
      setError(String(e));
      setLeaving(false);
    }
  };
  return (
    <>
      <p className="paired">
        <span className="dot" />
        {isPublicRelay(space.relay) ? (
          <span>
            Syncing through the <strong>free YACS relay</strong>
          </span>
        ) : (
          <span>
            Syncing through <strong>{space.relay}</strong>
          </span>
        )}
      </p>
      {describeLimits(limits) && <p className="hint plan">Free plan: {describeLimits(limits)}.</p>}
      <SpaceName space={space.id} name={space.name} />
      <InviteDevice space={space.id} relay={space.relay} />
      <div className="leave">
        {error && <p className="error">{error}</p>}
        {confirming ? (
          <div className="confirm" role="alertdialog" aria-labelledby="leave-question">
            <p id="leave-question">
              Leave “{space.name}”? This computer stops sharing clips with the space. To come back, you'll need an
              invite from one of its devices.
            </p>
            <div className="actions">
              <button onClick={() => setConfirming(false)} disabled={leaving} autoFocus>
                Cancel
              </button>
              <button className="danger-fill" onClick={leave} disabled={leaving}>
                {leaving ? "Leaving…" : "Leave space"}
              </button>
            </div>
          </div>
        ) : (
          <button className="link danger" onClick={() => setConfirming(true)}>
            Leave this space…
          </button>
        )}
      </div>
    </>
  );
}

/** Saves once typing pauses, like the device name. */
function SpaceName({ space, name }: { space: string; name: string }) {
  const [value, setValue] = useState(name);
  const [error, setError] = useState<string | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);

  // Renamed from elsewhere (the other window, say) while not typing here.
  useEffect(() => {
    if (!timer.current) setValue(name);
  }, [name]);

  const save = async (next: string) => {
    clearTimeout(timer.current);
    timer.current = undefined;
    if (!next.trim()) {
      setError("The name can't be empty.");
      return;
    }
    setError(null);
    try {
      setValue(await platform.renameSpace(space, next));
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <label className="space-name">
      Name <span className="optional">only on this computer; your other devices keep their own</span>
      <input
        required
        maxLength={64}
        spellCheck={false}
        autoCorrect="off"
        value={value}
        onChange={(e) => {
          const next = e.target.value;
          setValue(next);
          clearTimeout(timer.current);
          timer.current = setTimeout(() => save(next), NAME_SAVE_MS);
        }}
        onBlur={() => timer.current && save(value)}
      />
      {error && <span className="error">{error}</span>}
    </label>
  );
}
