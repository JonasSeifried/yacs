import { useEffect, useRef } from "react";
import { platform } from "../platform";
import { stepPick } from "../shared/picks";
import type { ClipMeta, Os, SpaceStatus } from "../shared/types";
import { cycleSpace, shortcutSpace } from "./tabs";

/** One picked clip is just the selected one: none are left picked. */
export const several = (ids: string[]) => (ids.length > 1 ? ids : []);

/** What Spotlight's keys read and do. */
export interface SpotlightKeys {
  os: Os;
  /** For ⌘1–⌘9 and Ctrl+Tab. */
  spaces: SpaceStatus[];
  /** The space shown. */
  active: string | null;
  switchTo(space: string): void;
  /** Status is loaded. */
  ready: boolean;
  inSpace: boolean;
  clips: ClipMeta[];
  selected: ClipMeta | null;
  many: boolean;
  pickedIds: string[];
  choices: { secs: number }[];
  ttl: number;
  /** Just sent: another ⌘V closes instead. */
  sent: boolean;
  /** The clips ⌘Z brings back. */
  undo: string[] | undefined;
  copy(plain: boolean): void;
  send(): void;
  saveImage(): void;
  /** ⌘L: a link to the selected clip, copied. */
  shareLink(): void;
  remove(): void;
  undoDelete(ids: string[]): void;
  changeTtl(secs: number): void;
  cancelHide(): void;
  pick(ids: string[]): void;
  select(id: string): void;
  /** Where a Shift-click range starts from now. */
  rangeFrom(from: { id: string; picks: string[] } | null): void;
}

/** Spotlight's keyboard: always the latest `keys`, one listener. */
export function useSpotlightKeys(keys: SpotlightKeys) {
  const latest = useRef(keys);
  latest.current = keys;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => handleKey(e, latest.current);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}

function handleKey(e: KeyboardEvent, k: SpotlightKeys) {
  const mod = k.os === "macos" ? e.metaKey : e.ctrlKey;
  const key = e.key.toLowerCase();
  const handled = () => e.preventDefault();

  const space = k.spaces.length > 1 ? (shortcutSpace(e, k.os, k.spaces) ?? cycleSpace(e, k.os, k.spaces, k.active)) : null;
  if (space) {
    handled();
    k.cancelHide();
    k.switchTo(space);
    return;
  }
  if (e.key === "Escape" && k.many) {
    handled();
    k.pick([]);
    return;
  }
  if (e.key === "Escape" || (k.sent && mod && key === "v")) {
    handled();
    platform.hideSpotlight();
    return;
  }
  // Doing anything else keeps Spotlight open.
  if (!["Shift", "Meta", "Control", "Alt"].includes(e.key)) k.cancelHide();

  if (mod && key === ",") {
    handled();
    platform.openSettings();
  } else if (!k.inSpace) {
    if (e.key === "Enter" && k.ready) {
      handled();
      platform.openSettings();
    }
  } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    handled();
    const { selected, clips } = k;
    if (!selected) return;
    const next = clips[clips.indexOf(selected) + (e.key === "ArrowDown" ? 1 : -1)];
    if (!next) return;
    // Shift+arrow picks as it goes, and unpicks going back.
    if (e.shiftKey) {
      k.pick(several(stepPick(k.pickedIds, selected.id, next.id)));
    } else {
      k.pick([]);
      k.rangeFrom(null);
    }
    k.select(next.id);
  } else if (mod && key === "a" && !window.getSelection()?.toString()) {
    // With text highlighted in the preview, ⌘A selects text as usual.
    handled();
    k.pick(several(k.clips.map((c) => c.id)));
    // A Shift-click after picking all picks just that range.
    k.rangeFrom(k.selected ? { id: k.selected.id, picks: [] } : null);
  } else if (mod && key === "c" && !k.many && window.getSelection()?.toString()) {
    // Text selected in the preview: let ⌘C copy just that.
  } else if (e.key === "Enter" || (mod && key === "c")) {
    handled();
    k.copy(e.key === "Enter" && e.shiftKey);
  } else if (mod && key === "z" && k.undo) {
    handled();
    k.undoDelete(k.undo);
  } else if (mod && key === "v") {
    handled();
    k.send();
  } else if (mod && key === "s") {
    handled();
    k.saveImage();
  } else if (mod && key === "l" && !k.many) {
    handled();
    k.shareLink();
  } else if (e.key === "Delete" || (k.os === "macos" && e.metaKey && e.key === "Backspace")) {
    // Deletes for every device, so a stray Backspace doesn't: macOS uses ⌘⌫ like Finder.
    handled();
    k.remove();
  } else if (e.key === "Tab") {
    handled();
    const { choices, ttl } = k;
    const i = choices.findIndex((o) => o.secs === ttl);
    const next = (i + (e.shiftKey ? -1 : 1) + choices.length) % choices.length;
    k.changeTtl(choices[next].secs);
  }
}
