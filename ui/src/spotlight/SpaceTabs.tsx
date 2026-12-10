import { type MouseEvent, useEffect, useRef, useState } from "react";
import { modKey } from "../shared/hotkey";
import { isPublicRelay } from "../shared/plan";
import type { Os, SpaceStatus } from "../shared/types";
import { NewClipsDot } from "../shared/NewClipsDot";
import { tabsWithOverflow } from "./tabs";

/** The id of what the tabs show: Spotlight's body. */
export const SPACE_PANEL = "space-panel";

/**
 * Spotlight's header with several spaces: one tab per space, a dot on those
 * with new clips, ⌘1–⌘9 shown while ⌘ (Ctrl) is held, and the spaces past
 * the fourth behind "More". The keyboard stays with the clip list, so tabs
 * never take focus: ⌘1–⌘9 and Ctrl+Tab / Ctrl+Shift+Tab (also ⌘⇧] / ⌘⇧[ on
 * a Mac) switch, and each tab names its shortcut for screen readers. The
 * tabs control `SPACE_PANEL`, the clip list and preview.
 */
export function SpaceTabs(props: {
  spaces: SpaceStatus[];
  active: string | null;
  /** Spaces with new clips. */
  dots: string[];
  os: Os;
  /** ⌘ (Ctrl) is held: show each tab's shortcut. */
  numbers: boolean;
  onSwitch: (space: string) => void;
}) {
  const { spaces, active, dots, os, numbers, onSwitch } = props;
  const { tabs, more } = tabsWithOverflow(spaces);
  const [open, setOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);
  const shownInMore = more.find((m) => m.space.id === active);

  // A click anywhere else closes "More".
  useEffect(() => {
    if (!open) return;
    const close = (e: globalThis.MouseEvent) => {
      if (!menu.current?.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [open]);

  const pick = (id: string) => {
    setOpen(false);
    onSwitch(id);
  };
  /** Clicking mustn't move focus off the clip list. */
  const keepFocus = (e: MouseEvent) => e.preventDefault();

  const label = (space: SpaceStatus, n: number) => (
    <>
      <span className="space-tab-name">{space.name}</span>
      {numbers && n <= 9 && <kbd className="space-tab-key">{modKey(os, String(n))}</kbd>}
      {dots.includes(space.id) && space.id !== active && <NewClipsDot />}
    </>
  );
  const tip = (space: SpaceStatus, n: number) => {
    const via = isPublicRelay(space.relay) ? "" : ` · through ${new URL(space.relay).host}`;
    return n <= 9 ? `${space.name} (${modKey(os, String(n))})${via}` : `${space.name}${via}`;
  };

  const shortcut = (n: number) => (n <= 9 ? `${os === "macos" ? "Meta" : "Control"}+${n}` : undefined);

  return (
    <div className="space-tabs">
      <div className="space-tab-list" role="tablist" aria-label="Spaces">
        {tabs.map(({ space, n }) => (
          <button
            key={space.id}
            role="tab"
            aria-selected={space.id === active}
            aria-controls={SPACE_PANEL}
            aria-keyshortcuts={shortcut(n)}
            className={`space-tab${space.id === active ? " active" : ""}`}
            title={tip(space, n)}
            tabIndex={-1}
            onMouseDown={keepFocus}
            onClick={() => pick(space.id)}
          >
            {label(space, n)}
          </button>
        ))}
      </div>
      {more.length > 0 && (
        <div className="space-more" ref={menu}>
          <button
            className={`space-tab${shownInMore ? " active" : ""}`}
            aria-haspopup="menu"
            aria-expanded={open}
            tabIndex={-1}
            onMouseDown={keepFocus}
            onClick={() => setOpen((o) => !o)}
          >
            <span className="space-tab-name">{shownInMore ? shownInMore.space.name : "More"}</span>
            {more.some((m) => m.space.id !== active && dots.includes(m.space.id)) && <NewClipsDot />}
            <span aria-hidden="true">▾</span>
          </button>
          {open && (
            <div className="space-menu" role="menu">
              {more.map(({ space, n }) => (
                <button
                  key={space.id}
                  role="menuitemradio"
                  aria-checked={space.id === active}
                  aria-keyshortcuts={shortcut(n)}
                  className={`space-menu-item${space.id === active ? " active" : ""}`}
                  title={tip(space, n)}
                  tabIndex={-1}
                  onMouseDown={keepFocus}
                  onClick={() => pick(space.id)}
                >
                  {label(space, n)}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
