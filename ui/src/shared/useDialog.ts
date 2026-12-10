import { useEffect, useRef } from "react";

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** What Tab can reach in `root`, in order. */
function focusables(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter((el) => !el.closest("[hidden], [inert]"));
}

/**
 * Keyboard behaviour for a sheet or dialog, on the element the returned ref
 * is put on (give it `tabIndex={-1}`): focus moves into it when it opens (to
 * an `autoFocus` element, else the first one Tab reaches), Escape calls
 * `onEscape` (none: Escape does nothing here, e.g. while busy), and focus
 * goes back to where it was when it closes. `trap`: Tab and Shift+Tab stay
 * inside, for modal sheets; a dialog inline on a page leaves it off.
 */
export function useDialog<T extends HTMLElement = HTMLDivElement>(onEscape: (() => void) | undefined, { trap = true } = {}) {
  const ref = useRef<T>(null);
  const escape = useRef(onEscape);
  escape.current = onEscape;

  useEffect(() => {
    const root = ref.current;
    if (!root) return;
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (!root.contains(document.activeElement)) {
      (root.querySelector<HTMLElement>("[autofocus], [data-autofocus]") ?? focusables(root)[0] ?? root).focus();
    }

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        // Before the page's own Escape (closing a window, unpicking clips).
        e.preventDefault();
        e.stopPropagation();
        escape.current?.();
        return;
      }
      if (e.key !== "Tab" || !trap || e.ctrlKey || e.metaKey || e.altKey) return;
      const items = focusables(root);
      const active = document.activeElement;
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
      // Back to what opened it, if that's still there and focus was inside.
      const inside = root.contains(document.activeElement) || document.activeElement === document.body || !document.activeElement;
      if (before?.isConnected && inside) before.focus();
    };
  }, [trap]);

  return ref;
}
