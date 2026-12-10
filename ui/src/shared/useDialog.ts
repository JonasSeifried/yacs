import { useEffect, useRef, useState } from "react";

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** What Tab can reach in `root`, in order. */
function focusables(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter((el) => !el.closest("[hidden], [inert]"));
}

interface Open {
  root: HTMLElement;
  trap: boolean;
}

/**
 * How the last thing was done: by keyboard, or by pointer (a tap, a click),
 * or nothing yet. A dialog opened by pointer takes focus itself rather than
 * its first button, as browsers draw the keyboard ring on a button focused
 * by script after a tap (Safari does), which only keyboard users need.
 */
let lastInput: "keyboard" | "pointer" | null = null;
if (typeof document !== "undefined") {
  document.addEventListener("pointerdown", () => (lastInput = "pointer"), true);
  document.addEventListener("keydown", () => (lastInput = "keyboard"), true);
}

/**
 * Whether the last thing was done by a tap or click: then focus put back
 * by script (with React's `autoFocus`, say) would show the keyboard ring.
 */
export function pointerUsedLast(): boolean {
  return lastInput === "pointer";
}

/** The dialogs open now, the last opened last: a key goes to one of them only. */
const stack: Open[] = [];

/** The dialog Escape is for: the newest modal one, or an inline one it was pressed in, if newer. */
function escapeTarget(target: EventTarget | null): Open | undefined {
  for (let i = stack.length - 1; i >= 0; i--) {
    const open = stack[i];
    if (open.trap || (target instanceof Node && open.root.contains(target))) return open;
  }
  return undefined;
}

/** The dialog that keeps Tab inside: the newest modal one. */
function tabTarget(): Open | undefined {
  for (let i = stack.length - 1; i >= 0; i--) if (stack[i].trap) return stack[i];
  return undefined;
}

/**
 * Keyboard behaviour for a sheet or dialog, on the element the returned ref
 * is put on (give it `tabIndex={-1}`): focus moves into it when it opens
 * (unless something in it has it already, like an element with React's
 * `autoFocus`, which React focuses itself before this runs; else to a
 * `data-autofocus` element or the first one Tab reaches, or, opened by a
 * tap or click, to the dialog itself, without a ring, from where Tab goes
 * to its first one), Escape calls
 * `onEscape` (none: Escape does nothing here, e.g. while busy), and focus
 * goes back to where it was before it opened once it closes.
 *
 * `trap`: Tab and Shift+Tab stay inside, and Escape anywhere is its own,
 * for modal sheets. A dialog inline on a page leaves it off: it only takes
 * Escape pressed inside it, so the rest of the page keeps its own. With
 * dialogs inside dialogs, only the newest one takes a key.
 */
export function useDialog<T extends HTMLElement = HTMLDivElement>(onEscape: (() => void) | undefined, { trap = true } = {}) {
  const ref = useRef<T>(null);
  const escape = useRef(onEscape);
  escape.current = onEscape;
  // Read while rendering, before an `autoFocus` inside moves focus.
  const [before] = useState(() => (document.activeElement instanceof HTMLElement ? document.activeElement : null));

  useEffect(() => {
    const root = ref.current;
    if (!root) return;
    const open: Open = { root, trap };
    stack.push(open);
    if (!root.contains(document.activeElement)) {
      const wanted = root.querySelector<HTMLElement>("[data-autofocus]");
      const first = lastInput === "pointer" ? null : focusables(root)[0];
      const target = wanted ?? first ?? root;
      // Ringless (see theme.css) only when a tap or click put it there; a
      // keyboard user keeps the ring wherever focus lands.
      if (target === root && lastInput === "pointer") {
        root.dataset.pointerFocus = "";
        root.addEventListener("blur", () => delete root.dataset.pointerFocus, { once: true });
      }
      // No ring after a tap where browsers take `focusVisible` (not all do yet).
      target.focus(lastInput === "pointer" ? ({ focusVisible: false } as FocusOptions) : undefined);
    }

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        // Closing an input method's suggestions, not the dialog.
        if (e.isComposing || escapeTarget(e.target) !== open) return;
        // Before the page's own Escape (closing a window, unpicking clips)
        // and any other dialog's.
        e.preventDefault();
        e.stopImmediatePropagation();
        escape.current?.();
        return;
      }
      if (e.key !== "Tab" || e.ctrlKey || e.metaKey || e.altKey) return;
      const items = focusables(root);
      const active = document.activeElement;
      // From the dialog itself (opened by a tap) on into it, not past it:
      // Safari's Tab skips buttons unless told otherwise.
      if (active === root && items.length > 0 && !(e.shiftKey && !trap)) {
        e.preventDefault();
        (e.shiftKey ? items[items.length - 1] : items[0]).focus();
        return;
      }
      if (tabTarget() !== open) return;
      if (items.length === 0) {
        e.preventDefault();
        root.focus();
      } else if (e.shiftKey && (active === items[0] || !root.contains(active) || active === root)) {
        e.preventDefault();
        items[items.length - 1].focus();
      } else if (!e.shiftKey && (active === items[items.length - 1] || !root.contains(active))) {
        e.preventDefault();
        items[0].focus();
      }
    };
    // Capturing, so it comes before listeners on the window.
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("keydown", onKey, true);
      stack.splice(stack.indexOf(open), 1);
      // Back to what opened it, if that's still there and focus was inside.
      const inside = root.contains(document.activeElement) || document.activeElement === document.body || !document.activeElement;
      if (before?.isConnected && inside) before.focus();
    };
  }, [trap, before]);

  return ref;
}
