// @vitest-environment jsdom
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useDialog } from "./useDialog";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function Sheet(props: { onClose: (() => void) | undefined; trap?: boolean; autoFocus?: boolean }) {
  const ref = useDialog(props.onClose, { trap: props.trap });
  return (
    <div ref={ref} tabIndex={-1} role="dialog">
      <button id="first">Close</button>
      <input id="middle" autoFocus={props.autoFocus} />
      <button id="last">Done</button>
    </div>
  );
}

let open: (show: boolean) => void = () => {};
function Page(props: { onClose: (() => void) | undefined; trap?: boolean; autoFocus?: boolean }) {
  const [shown, setShown] = useState(false);
  open = setShown;
  return (
    <>
      <button id="opener">Open</button>
      <input id="outside" />
      {shown && <Sheet onClose={props.onClose} trap={props.trap} autoFocus={props.autoFocus} />}
    </>
  );
}

const byId = (id: string) => document.getElementById(id)!;
const press = (key: string, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  (document.activeElement ?? document.body).dispatchEvent(event);
  return event;
};

function mount(onClose: (() => void) | undefined, trap?: boolean, autoFocus?: boolean) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  act(() => root.render(<Page onClose={onClose} trap={trap} autoFocus={autoFocus} />));
  byId("opener").focus();
  act(() => open(true));
  return () => {
    act(() => root.unmount());
    host.remove();
  };
}

let unmount = () => {};
afterEach(() => {
  unmount();
  // Each test starts as if by keyboard, whatever the last one did.
  document.dispatchEvent(new KeyboardEvent("keydown", { key: "Shift" }));
});

describe("useDialog", () => {
  it("moves focus in, keeps Tab inside, closes on Escape and gives focus back", () => {
    const onClose = vi.fn();
    unmount = mount(onClose);
    expect(document.activeElement).toBe(byId("first"));

    byId("last").focus();
    expect(press("Tab").defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(byId("first"));
    expect(press("Tab", { shiftKey: true }).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(byId("last"));
    // In between, the browser moves on as usual.
    byId("first").focus();
    expect(press("Tab").defaultPrevented).toBe(false);

    const onWindow = vi.fn();
    window.addEventListener("keydown", onWindow);
    press("Escape");
    window.removeEventListener("keydown", onWindow);
    expect(onClose).toHaveBeenCalledOnce();
    expect(onWindow).not.toHaveBeenCalled();

    act(() => open(false));
    expect(document.activeElement).toBe(byId("opener"));
  });

  it("opened by a tap, holds focus itself, so no button shows the keyboard ring", () => {
    const onClose = vi.fn();
    document.dispatchEvent(new Event("pointerdown"));
    unmount = mount(onClose);
    const sheet = document.querySelector<HTMLElement>('[role="dialog"]')!;
    expect(document.activeElement).toBe(sheet);
    expect(sheet.dataset.pointerFocus).toBe("");
    // Tab goes on into it, not past it; Shift+Tab to its last.
    expect(press("Tab").defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(byId("first"));
    // Ringless only while it holds focus itself.
    expect(sheet.dataset.pointerFocus).toBeUndefined();
    sheet.focus();
    expect(press("Tab", { shiftKey: true }).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(byId("last"));
    press("Escape");
    expect(onClose).toHaveBeenCalledOnce();
    act(() => open(false));
    expect(document.activeElement).toBe(byId("opener"));
    // By keyboard, its first button again.
    byId("opener").focus();
    press("Enter");
    act(() => open(true));
    expect(document.activeElement).toBe(byId("first"));
  });

  it("keeps the ring on a dialog a keyboard user lands on itself", () => {
    function Empty() {
      const ref = useDialog(vi.fn());
      return <div ref={ref} tabIndex={-1} role="dialog" id="empty" />;
    }
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    act(() => root.render(<Empty />));
    unmount = () => {
      act(() => root.unmount());
      host.remove();
    };
    expect(document.activeElement).toBe(byId("empty"));
    expect(byId("empty").dataset.pointerFocus).toBeUndefined();
  });

  it("ignores Escape while there's nothing to call, and leaves Tab alone without a trap", () => {
    unmount = mount(undefined, false);
    expect(press("Escape").defaultPrevented).toBe(true);
    expect(byId("first")).toBeTruthy();
    byId("last").focus();
    expect(press("Tab").defaultPrevented).toBe(false);
  });

  it("gives focus back to what opened it, even with an autoFocus inside", () => {
    unmount = mount(vi.fn(), true, true);
    expect(document.activeElement).toBe(byId("middle"));
    act(() => open(false));
    expect(document.activeElement).toBe(byId("opener"));
  });

  it("leaves Escape outside an inline dialog to the page, and while composing", () => {
    const onClose = vi.fn();
    unmount = mount(onClose, false);
    byId("outside").focus();
    expect(press("Escape").defaultPrevented).toBe(false);
    expect(onClose).not.toHaveBeenCalled();
    byId("middle").focus();
    expect(press("Escape", { isComposing: true }).defaultPrevented).toBe(false);
    expect(onClose).not.toHaveBeenCalled();
    press("Escape");
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("closes only the newest of two dialogs", () => {
    const outer = vi.fn();
    const inner = vi.fn();
    function Nested() {
      const ref = useDialog(outer);
      const [shown, setShown] = useState(false);
      open = setShown;
      return (
        <div ref={ref} tabIndex={-1} role="dialog">
          <button id="outer">Outer</button>
          {shown && <Sheet onClose={inner} />}
        </div>
      );
    }
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    act(() => root.render(<Nested />));
    act(() => open(true));
    expect(document.activeElement).toBe(byId("first"));
    press("Escape");
    expect(inner).toHaveBeenCalledOnce();
    expect(outer).not.toHaveBeenCalled();
    act(() => open(false));
    expect(document.activeElement).toBe(byId("outer"));
    press("Escape");
    expect(outer).toHaveBeenCalledOnce();
    unmount = () => {
      act(() => root.unmount());
      host.remove();
    };
  });
});
