import { useCallback, useEffect, useState } from "react";
import { platform } from "../platform";
import { maxTtlSecs } from "../shared/plan";
import type { ServerConfig, SpaceLimits, Status } from "../shared/types";
import { Updates } from "./Updates";
import { CommandLine } from "./CommandLine";
import { SpaceSettings } from "./SpaceSettings";
import { SetUpSpace } from "./SetUpSpace";
import { PreferencesForm } from "./PreferencesForm";

export function Settings() {
  const [status, setStatus] = useState<Status | null>(null);
  const [serverConfig, setServerConfig] = useState<ServerConfig | null>(null);
  const [limits, setLimits] = useState<SpaceLimits | null>(null);

  const refresh = useCallback(async () => {
    const s = await platform.status();
    setStatus(s);
    const [config, spaceLimits] = s.space
      ? await Promise.all([platform.serverConfig(s.space.id).catch(() => null), platform.spaceLimits(s.space.id).catch(() => null)])
      : [null, null];
    setServerConfig(config);
    setLimits(spaceLimits);
  }, []);

  useEffect(() => {
    refresh();
    // Settings stays loaded while hidden: re-read the relay's version etc. each time it opens.
    const subscriptions = [platform.onStatusChanged(refresh), platform.onSettingsShown(refresh)];
    return () => subscriptions.forEach((s) => s.then((unsubscribe) => unsubscribe()));
  }, [refresh]);

  // Esc and ⌘W / Ctrl+W close the window, like its close button. The hotkey
  // recorder takes Esc for itself (and prevents the default) while recording.
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      const mod = status?.os === "macos" ? e.metaKey : e.ctrlKey;
      if (e.defaultPrevented) return;
      if (e.key === "Escape" || (mod && e.key.toLowerCase() === "w")) {
        e.preventDefault();
        platform.hideSettings();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [status?.os]);

  if (!status) return null;
  return (
    <main className="settings">
      <section className="card">
        <h2>{status.space ? "Space" : "Welcome to YACS"}</h2>
        {status.space ? <SpaceSettings space={status.space} limits={limits} /> : <SetUpSpace />}
      </section>
      <section className="card">
        <h2>Preferences</h2>
        <PreferencesForm status={status} maxTtlSecs={maxTtlSecs(serverConfig, limits)} />
      </section>
      {status.cli.available && (
        <section className="card">
          <h2>Command line</h2>
          <CommandLine status={status} />
        </section>
      )}
      <section className="card">
        <h2>Updates</h2>
        <Updates status={status} serverConfig={serverConfig} />
      </section>
    </main>
  );
}
