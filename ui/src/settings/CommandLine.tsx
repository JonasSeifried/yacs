import { useState } from "react";
import { platform } from "../platform";
import type { Status } from "../shared/types";

/** The `yacs` command that comes with the app, on the PATH only if the user wants it. */
export function CommandLine({ status }: { status: Status }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { installed, location } = status.cli;

  const run = async (action: () => Promise<void>) => {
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

  return (
    <>
      {installed ? (
        <p className="hint">
          {status.os === "windows" ? (
            <>
              <code>yacs</code> is on your PATH (from {location}). Open a new terminal to use it.
            </>
          ) : (
            <>
              <code>yacs</code> is installed at {location}.
            </>
          )}{" "}
          Try <code>yacs send notes.txt</code> or <code>yacs recv</code>. It updates along with the app,
          and it's always in the same space as this computer.
        </p>
      ) : (
        <p className="hint">
          Adds the <code>yacs</code> command for terminals and scripts, always in the same space as this
          computer{status.space && ` (now “${status.space.name}”)`}.{" "}
          {status.os === "macos"
            ? `It goes to ${location}; macOS may ask for your password.`
            : "It updates along with the app."}
        </p>
      )}
      {error && <p className="error">{error}</p>}
      <div className="actions">
        {installed ? (
          <button onClick={() => run(platform.uninstallCli)} disabled={busy}>
            {busy ? "Removing…" : "Remove command"}
          </button>
        ) : (
          <button onClick={() => run(platform.installCli)} disabled={busy}>
            {busy ? "Installing…" : "Install command"}
          </button>
        )}
      </div>
    </>
  );
}
