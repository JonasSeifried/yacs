import { type ReactNode, useEffect, useRef, useState } from "react";
import { pointerUsedLast, useDialog } from "../shared/useDialog";
import { platform } from "../platform";
import { isPublicRelay } from "../shared/plan";
import { PremiumPanel } from "../shared/Premium";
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
  /** The relay takes premium keys. */
  const [premium, setPremium] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** Asked here rather than with confirm(), which webviews show as a bare browser dialog. */
  const [confirming, setConfirming] = useState<"leave" | "reset" | null>(null);
  const [busy, setBusy] = useState(false);
  /** The button that asked last, which has focus again once the question goes (it's a new button then). */
  const [asked, setAsked] = useState<"leave" | "reset" | null>(null);
  const ask = (what: "leave" | "reset") => {
    setAsked(what);
    setConfirming(what);
  };

  const readLimits = () => platform.spaceLimits(space.id).then(setLimits, () => {});
  useEffect(() => {
    readLimits();
    platform.serverConfig(space.id).then((c) => setPremium(!!c.accounts?.premium), () => {});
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
      <PremiumPanel
        key={space.id}
        limits={limits}
        available={premium}
        onChanged={readLimits}
        actions={{
          status: (key) => platform.premiumStatus(space.id, key),
          upgrade: (key, from) => platform.upgradeSpace(space.id, key, from),
          downgrade: (key) => platform.downgradeSpace(space.id, key, null),
        }}
      />
      <SpaceName space={space.id} name={space.name} />
      <InviteDevice space={space.id} relay={space.relay} open={invite} />
      {limits?.drops && <SharedLinks space={space.id} />}
      <div className="leave">
        {error && <p className="error">{error}</p>}
        {confirming === "leave" ? (
          <Confirm labelledBy="leave-question" onCancel={busy ? undefined : () => setConfirming(null)}>
            <p id="leave-question">
              Leave “{space.name}”? This computer stops sharing clips with the space. To come back, you'll need an
              invite from one of its devices.
            </p>
            <div className="actions">
              <button onClick={() => setConfirming(null)} disabled={busy}>
                Cancel
              </button>
              <button className="danger-fill" onClick={leave} disabled={busy}>
                {busy ? "Leaving…" : "Leave space"}
              </button>
            </div>
          </Confirm>
        ) : confirming === "reset" ? (
          <Confirm labelledBy="reset-question" onCancel={busy ? undefined : () => setConfirming(null)}>
            <p id="reset-question">
              Reset “{space.name}”? Nobody can be taken out of a space, since every device in it has its key. Resetting
              gives it a new key, on the same relay, and deletes its clips: every other device and person drops out,
              and you invite the ones you still want again.{limits?.plan === "premium" && " Premium moves to the new key."}
            </p>
            <div className="actions">
              <button onClick={() => setConfirming(null)} disabled={busy}>
                Cancel
              </button>
              <button className="danger-fill" onClick={reset} disabled={busy}>
                {busy ? "Resetting…" : "Reset space"}
              </button>
            </div>
          </Confirm>
        ) : (
          <div className="actions">
            <button className="link danger" onClick={() => ask("reset")} autoFocus={asked === "reset" && !pointerUsedLast()}>
              Reset…
            </button>
            <button className="link danger" onClick={() => ask("leave")} autoFocus={asked === "leave" && !pointerUsedLast()}>
              Leave…
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * Asking before leaving, resetting or stopping a link, in place of the
 * buttons: Cancel has focus (put it first), or the box itself, ringless,
 * after a click (see `useDialog`); Escape inside cancels (`onCancel`; none
 * while busy), and focus goes back to the button that asked once it's
 * answered (give the new one `autoFocus`, unless `pointerUsedLast()`).
 */
export function Confirm(props: { labelledBy: string; onCancel: (() => void) | undefined; children: ReactNode }) {
  const box = useDialog(props.onCancel, { trap: false });
  return (
    <div ref={box} tabIndex={-1} className="confirm" role="alertdialog" aria-labelledby={props.labelledBy}>
      {props.children}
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
