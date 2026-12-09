import { useState } from "react";
import { platform } from "../platform";
import type { ServerConfig, Status } from "../shared/types";
import { relayBehind } from "../shared/version";

/**
 * The relay doesn't update itself, and the desktop app does, so the relay
 * falls behind unless someone pulls the new image. `latest` is the newest
 * release this app knows of.
 */
function RelayHint({ relay, latest }: { relay: string | undefined; latest: string }) {
  if (!relayBehind(relay, latest)) return null;
  return (
    <p className="hint">
      Relay update available: {latest} (the relay runs {relay ?? "a version before 0.2.0"}). Update it on the server
      with <span className="mono">yacs relay update</span>, or{" "}
      <span className="mono">docker compose pull && docker compose up -d</span>.
    </p>
  );
}

export function Updates({ status, serverConfig }: { status: Status; serverConfig: ServerConfig | null }) {
  const [state, setState] = useState<"idle" | "checking" | "current" | "installing">("idle");
  const [error, setError] = useState<string | null>(null);

  const check = async () => {
    setState("checking");
    setError(null);
    try {
      setState((await platform.checkUpdate()) ? "idle" : "current");
    } catch (e) {
      setError(String(e));
      setState("idle");
    }
  };
  const install = async () => {
    setState("installing");
    setError(null);
    try {
      await platform.installUpdate(); // restarts on success
    } catch (e) {
      setError(String(e));
      setState("idle");
    }
  };

  return (
    <>
      <p className="hint">
        YACS {status.version}
        {state === "current" && " is up to date."}
        {serverConfig?.version && ` · relay ${serverConfig.version}`}
      </p>
      {serverConfig && <RelayHint relay={serverConfig.version} latest={status.update ?? status.version} />}
      {(error ?? status.updateError) && <p className="error">{error ?? status.updateError}</p>}
      <div className="actions">
        {status.updateInstalling ? (
          <button className="primary" disabled>
            Installing {status.updateInstalling}…
          </button>
        ) : status.update ? (
          <button className="primary" onClick={install} disabled={state === "installing"}>
            {state === "installing" ? "Installing…" : `Update to ${status.update} and restart`}
          </button>
        ) : (
          <button onClick={check} disabled={state === "checking"}>
            {state === "checking" ? "Checking…" : "Check for updates"}
          </button>
        )}
      </div>
    </>
  );
}
