import { useEffect, useRef, useState } from "react";
import { platform } from "../platform";
import { describeLimits, isPublicRelay } from "../shared/plan";
import type { SpaceLimits, SpaceStatus } from "../shared/types";
import { NAME_SAVE_MS, started } from "./shared";
import { InviteDevice } from "./InviteDevice";
import { SharedLinks } from "./SharedLinks";

/**
 * One space, opened in the Spaces list: its relay and plan, its name here,
 * inviting to it, and resetting or leaving it. `invite`: open an invite at
 * once. `onReset` hears the id the space has after a reset.
 */
export function SpaceSettings(props: { space: SpaceStatus; invite: boolean; onReset: (space: string) => void }) {
  const { space, invite, onReset } = props;
  const [limits, setLimits] = useState<SpaceLimits | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** Asked here rather than with confirm(), which webviews show as a bare browser dialog. */
  const [confirming, setConfirming] = useState<"leave" | "reset" | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    platform.spaceLimits(space.id).then(setLimits, () => {});
  }, [space.id]);

  const act = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  const leave = () => act(() => platform.leaveSpace(space.id));
  const reset = () =>
    act(async () => {
      started.here = true; // the new space's invite opens by itself
      try {
        onReset(await platform.resetSpace(space.id));
      } catch (e) {
        started.here = false;
        throw e;
      }
      setConfirming(null);
    });

  return (
    <div className="space-details">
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
      <InviteDevice space={space.id} relay={space.relay} open={invite} />
      {limits?.drops && <SharedLinks space={space.id} />}
      <div className="leave">
        {error && <p className="error">{error}</p>}
        {confirming === "leave" ? (
          <div className="confirm" role="alertdialog" aria-labelledby="leave-question">
            <p id="leave-question">
              Leave “{space.name}”? This computer stops sharing clips with the space. To come back, you'll need an
              invite from one of its devices.
            </p>
            <div className="actions">
              <button onClick={() => setConfirming(null)} disabled={busy} autoFocus>
                Cancel
              </button>
              <button className="danger-fill" onClick={leave} disabled={busy}>
                {busy ? "Leaving…" : "Leave space"}
              </button>
            </div>
          </div>
        ) : confirming === "reset" ? (
          <div className="confirm" role="alertdialog" aria-labelledby="reset-question">
            <p id="reset-question">
              Reset “{space.name}”? Nobody can be taken out of a space, since every device in it has its key. Resetting
              gives it a new key, on the same relay, and deletes its clips: every other device and person drops out,
              and you invite the ones you still want again.
            </p>
            <div className="actions">
              <button onClick={() => setConfirming(null)} disabled={busy} autoFocus>
                Cancel
              </button>
              <button className="danger-fill" onClick={reset} disabled={busy}>
                {busy ? "Resetting…" : "Reset space"}
              </button>
            </div>
          </div>
        ) : (
          <div className="actions">
            <button className="link danger" onClick={() => setConfirming("reset")}>
              Reset…
            </button>
            <button className="link danger" onClick={() => setConfirming("leave")}>
              Leave…
            </button>
          </div>
        )}
      </div>
    </div>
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
