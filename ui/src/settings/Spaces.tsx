import { useState } from "react";
import { modKey } from "../shared/hotkey";
import { isPublicRelay } from "../shared/plan";
import type { Status } from "../shared/types";
import { SetUpSpace } from "./SetUpSpace";
import { SpaceSettings } from "./SpaceSettings";

/**
 * Every space this computer is in, in Spotlight's order (⌘1–⌘9): one opens
 * at a time, with its name, invites, plan and Leave. Then starting or
 * joining another one.
 */
/** `onPlanChanged`: a space was upgraded or lost premium, so its limits changed. */
export function Spaces({ status, onPlanChanged }: { status: Status; onPlanChanged: () => void }) {
  /** The space opened, and whether its invite opens right away. */
  const [open, setOpen] = useState<{ space: string; invite: boolean } | null>(() =>
    status.spaces.length === 1 ? { space: status.spaces[0].id, invite: false } : null,
  );
  const [adding, setAdding] = useState(false);
  const shown = (id: string) => open?.space === id;
  const toggle = (id: string, invite = false) => setOpen(shown(id) && !invite ? null : { space: id, invite });

  return (
    <>
      <ul className="spaces">
        {status.spaces.map((space, i) => (
          <li key={space.id} className={`space-row${shown(space.id) ? " open" : ""}`}>
            <div className="space-summary">
              <button
                className="space-toggle"
                aria-expanded={shown(space.id)}
                onClick={() => toggle(space.id)}
              >
                <span className="space-row-name">{space.name}</span>
                {!isPublicRelay(space.relay) && <span className="space-row-relay">{new URL(space.relay).host}</span>}
                {status.space?.id === space.id && status.spaces.length > 1 && (
                  <span className="space-row-shown">in Spotlight</span>
                )}
              </button>
              {i < 9 && status.spaces.length > 1 && <kbd className="space-row-key">{modKey(status.os, String(i + 1))}</kbd>}
              {!shown(space.id) && <button onClick={() => toggle(space.id, true)}>Invite…</button>}
            </div>
            {shown(space.id) && (
              <SpaceSettings
                // A new invite remounts the panel, so it opens.
                key={`${space.id}-${open?.invite}`}
                space={space}
                invite={open?.invite ?? false}
                onPlanChanged={onPlanChanged}
              />
            )}
          </li>
        ))}
      </ul>
      <div className="add-space">
        {adding ? (
          <>
            <SetUpSpace
              more
              onAdded={(id) => {
                setAdding(false);
                setOpen({ space: id, invite: false });
              }}
            />
            <button className="link" onClick={() => setAdding(false)}>
              Cancel
            </button>
          </>
        ) : (
          <button onClick={() => setAdding(true)}>New space or join one…</button>
        )}
      </div>
    </>
  );
}
