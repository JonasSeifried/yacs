import { type FormEvent, useState } from "react";
import { platform } from "../platform";
import { PUBLIC_RELAY } from "../shared/plan";
import { started } from "./shared";

/**
 * Before this computer is in a space: new to YACS (start one, on the free
 * relay or your own), or connecting to your other devices' space with an
 * invite link or code. With `more`, the same for another space beside the
 * ones this computer is in; `onAdded` hears the new space's id.
 */
export function SetUpSpace({ more = false, onAdded }: { more?: boolean; onAdded?: (space: string) => void }) {
  const [step, setStep] = useState<"choose" | "join" | "start">("choose");
  const [link, setLink] = useState("");
  /** Your own relay instead of the free one, for codes and new spaces. */
  const [own, setOwn] = useState(false);
  const [serverUrl, setServerUrl] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState<"join" | "create" | null>(null);
  const [error, setError] = useState<{ form: "join" | "create"; text: string } | null>(null);

  const run = async (form: "join" | "create", action: () => Promise<void>) => {
    setBusy(form);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError({ form, text: String(e) });
    } finally {
      setBusy(null);
    }
  };
  // A code (`7-tulip-apple`) doesn't say where its relay is, unlike a link.
  const isCode = /^\s*\d/.test(link);
  const join = (e: FormEvent) => {
    e.preventDefault();
    if (!link.trim()) return setError({ form: "join", text: "Type the code, or paste the link." });
    if (isCode && own && !serverUrl.trim()) return setError({ form: "join", text: "Enter your relay's URL." });
    run("join", async () => {
      const space = await platform.joinSpace(link, isCode && own ? serverUrl : null);
      setLink("");
      onAdded?.(space);
    });
  };
  /** The invite panel opens once the space is there, as the next step. */
  const create = (relay: string, key: string | null) =>
    run("create", async () => {
      started.here = true;
      try {
        onAdded?.(await platform.createSpace(relay, key, null));
      } catch (e) {
        started.here = false;
        throw e;
      }
      setStep("choose");
    });
  const back = () => {
    setError(null);
    setOwn(false);
    setStep("choose");
  };
  const relayUrl = (hint: string) => (
    <label>
      Relay URL <span className="optional">{hint}</span>
      <input
        type="url"
        required
        spellCheck={false}
        autoCorrect="off"
        autoCapitalize="off"
        placeholder="https://clip.example.com"
        value={serverUrl}
        onChange={(e) => {
          // An invite link pasted here out of habit belongs in the first field.
          if (/#(join|pair)=/.test(e.target.value)) {
            setLink(e.target.value.trim());
            setServerUrl("");
            setStep("join");
          } else {
            setServerUrl(e.target.value);
          }
        }}
      />
    </label>
  );

  if (step === "join") {
    return (
      <form onSubmit={join} noValidate>
        <p className="hint lead">
          On the device that has YACS, open <strong>Settings → Invite a device</strong>. Then type the code it shows here,
          or paste its link.
        </p>
        <label>
          Code or invite link
          <input
            required
            autoFocus
            value={link}
            onChange={(e) => setLink(e.target.value)}
            placeholder="7-tulip-apple  or  https://…/#join=…"
            autoComplete="off"
            spellCheck={false}
          />
        </label>
        {isCode &&
          (own ? (
            relayUrl("shown under the code")
          ) : (
            <p className="hint">
              On the free YACS relay.{" "}
              <button type="button" className="link" onClick={() => setOwn(true)}>
                The code is for my own relay
              </button>
            </p>
          ))}
        {error?.form === "join" && <p className="error">{error.text}</p>}
        <div className="actions">
          <button type="button" onClick={back} disabled={busy !== null}>
            Back
          </button>
          <button className="primary" type="submit" disabled={busy !== null}>
            {busy === "join" ? "Joining…" : "Join"}
          </button>
        </div>
      </form>
    );
  }

  if (step === "start") {
    return (
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (!serverUrl.trim()) return setError({ form: "create", text: "Enter your relay's URL." });
          create(serverUrl, token || null);
        }}
        noValidate
      >
        <p className="hint lead">A relay you run, with your own limits. You'll add your other devices next.</p>
        {relayUrl("")}
        <label>
          Account key <span className="optional">the relay's YACS_ACCESS_TOKEN, if it has one</span>
          <input type="password" value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" />
        </label>
        {error?.form === "create" && <p className="error">{error.text}</p>}
        <div className="actions">
          <button type="button" onClick={back} disabled={busy !== null}>
            Back
          </button>
          <button className="primary" type="submit" disabled={busy !== null}>
            {busy === "create" ? "Starting…" : "Start"}
          </button>
        </div>
      </form>
    );
  }

  if (more) {
    return (
      <div className="welcome">
        <button className="path" onClick={() => create(PUBLIC_RELAY, null)} disabled={busy !== null}>
          <strong>{busy === "create" ? "Starting…" : "Start a new space"}</strong>
          <span>For sharing with someone, or keeping work apart. You'll invite who it's for next.</span>
        </button>
        <button className="path" onClick={() => (setError(null), setStep("join"))} disabled={busy !== null}>
          <strong>Join a space</strong>
          <span>With the code or link shown on a device that's in it.</span>
        </button>
        {error?.form === "create" && <p className="error">{error.text}</p>}
        <p className="hint">
          <button
            type="button"
            className="link"
            onClick={() => {
              setError(null);
              setOwn(true);
              setStep("start");
            }}
          >
            Start one on my own relay
          </button>
        </p>
      </div>
    );
  }

  return (
    <div className="welcome">
      <p className="hint lead">Copy on one device, paste on another.</p>
      <button className="path primary" onClick={() => create(PUBLIC_RELAY, null)} disabled={busy !== null}>
        <strong>{busy === "create" ? "Starting…" : "I'm new to YACS"}</strong>
        <span>Set it up here first, then add your other devices.</span>
      </button>
      <button className="path" onClick={() => (setError(null), setStep("join"))} disabled={busy !== null}>
        <strong>I already use YACS on another device</strong>
        <span>Connect this computer with the code or link shown there.</span>
      </button>
      {error?.form === "create" && <p className="error">{error.text}</p>}
      <p className="hint">
        New spaces use the free YACS relay: clips up to 10 MB, kept up to an hour. Privacy:{" "}
        {PUBLIC_RELAY.replace("https://", "")}/privacy.{" "}
        <button
          type="button"
          className="link"
          onClick={() => {
            setError(null);
            setOwn(true);
            setStep("start");
          }}
        >
          Use my own relay
        </button>
      </p>
    </div>
  );
}
