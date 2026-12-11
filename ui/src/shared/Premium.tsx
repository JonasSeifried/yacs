import { useState } from "react";
import { planLine, premiumKeyProblem } from "./plan";
import type { PremiumSpace, PremiumView, SpaceLimits } from "./types";

/** What the panel asks of its host; the key is only passed through, never kept. */
export interface PremiumActions {
  status(key: string): Promise<PremiumView>;
  /** Upgrades this space, moving premium from the key's space with the space id `from` if given. */
  upgrade(key: string, from: string | null): Promise<PremiumView>;
  /** Takes premium from this space. */
  downgrade(key: string): Promise<PremiumView>;
}

type Step =
  | { kind: "closed" }
  | { kind: "upgrade" }
  | { kind: "remove" }
  /** The key upgrades as many spaces as it may: pick one to move premium from. */
  | { kind: "move"; view: PremiumView };

/**
 * A space's plan in its Settings, with the premium badge, and upgrading,
 * moving or removing premium with a premium key pasted here. `available`:
 * the relay takes premium keys. `onChanged`: read the space's limits again.
 */
export function PremiumPanel(props: {
  limits: SpaceLimits | null;
  available: boolean;
  actions: PremiumActions;
  onChanged: () => void;
}) {
  const { limits, available, actions, onChanged } = props;
  const [step, setStep] = useState<Step>({ kind: "closed" });
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const premium = limits?.plan === "premium";
  const line = planLine(limits);

  const close = () => {
    setStep({ kind: "closed" });
    setKey(""); // not kept past what it was pasted for
    setError(null);
  };
  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const finish = (message: string) => {
    close();
    setDone(message);
    onChanged();
  };

  const submit = () => {
    const problem = premiumKeyProblem(key);
    if (problem) {
      setError(problem);
      return;
    }
    if (step.kind === "remove") {
      run(async () => {
        await actions.downgrade(key);
        finish("This space is on the free plan again. Nothing in it was deleted.");
      });
      return;
    }
    run(async () => {
      const view = await actions.status(key);
      if (view.ended) throw new Error("This premium key has ended.");
      if (!view.attached.some((s) => s.this) && view.attached.length >= view.spaces) {
        setStep({ kind: "move", view });
        return;
      }
      await actions.upgrade(key, null);
      finish("This space is premium now, for everyone in it.");
    });
  };
  const move = (from: PremiumSpace) =>
    run(async () => {
      await actions.upgrade(key, from.id);
      finish(`Premium moved here from ${from.name ? `“${from.name}”` : "the other space"}.`);
    });

  return (
    <div className="premium">
      {premium && (
        <p className="premium-head">
          <span className="premium-badge">Premium</span>
        </p>
      )}
      {line && <p className="plan-line">{line}</p>}
      {done && step.kind === "closed" && (
        <p className="premium-done" role="status">
          {done}
        </p>
      )}
      {step.kind === "closed" && (premium || (available && limits?.plan === "free")) && (
        <button
          type="button"
          className="link"
          onClick={() => {
            setDone(null);
            setStep({ kind: premium ? "remove" : "upgrade" });
          }}>
          {premium ? "Remove premium…" : "Upgrade to Premium…"}
        </button>
      )}
      {(step.kind === "upgrade" || step.kind === "remove") && (
        // Not a <form> with a password field: browsers would offer to save the key.
        <div className="premium-form">
          <label>
            Premium key <span className="optional">only sent to the relay, not saved</span>
            <input
              type="text"
              className="premium-key"
              autoFocus
              autoComplete="off"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              data-1p-ignore
              data-lpignore="true"
              placeholder="yacs_acct_…"
              value={key}
              onChange={(e) => setKey(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !busy) {
                  e.preventDefault();
                  submit();
                }
              }}
            />
          </label>
          <p className="optional">
            {step.kind === "upgrade"
              ? "Everyone in this space gets premium; they don't need the key."
              : "This frees the key's slot for another space. Nothing in this space is deleted."}
          </p>
          {error && <p className="error">{error}</p>}
          <div className="actions">
            <button type="button" onClick={close} disabled={busy}>
              Cancel
            </button>
            <button type="button" className="primary" onClick={submit} disabled={busy}>
              {busy ? "Checking…" : step.kind === "upgrade" ? "Upgrade" : "Remove premium"}
            </button>
          </div>
        </div>
      )}
      {step.kind === "move" && (
        <div className="premium-form">
          <p>
            This key upgrades {step.view.spaces === 1 ? "a space" : `${step.view.spaces} spaces`} already. Move premium
            here from:
          </p>
          <ul className="premium-spaces">
            {step.view.attached.map((s) => (
              <li key={s.id}>
                <span>{s.name ? `“${s.name}”` : <span className="optional">a space not on this device ({s.id})</span>}</span>
                <button type="button" onClick={() => move(s)} disabled={busy}>
                  Move here
                </button>
              </li>
            ))}
          </ul>
          {error && <p className="error">{error}</p>}
          <div className="actions">
            <button type="button" onClick={close} disabled={busy}>
              Cancel
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
