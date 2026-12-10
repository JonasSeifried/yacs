// @vitest-environment jsdom
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useDialog } from "./useDialog";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function Sheet(props: { onClose: (() => void) | undefined; trap?: boolean }) {
  const ref = useDialog(props.onClose, { trap: props.trap });
  return (
    <div ref={ref} tabIndex={-1} role="dialog">
      <button id="first">Close</button>
      <input id="middle" />
      <button id="last">Done</button>
    </div>
  );
}

let open: (show: boolean) => void = () => {};
function Page(props: { onClose: (() => void) | undefined; trap?: boolean }) {
  const [shown, setShown] = useState(false);
  open = setShown;
  return (
    <>
      <button id="opener">Open</button>
      {shown && <Sheet onClose={props.onClose} trap={props.trap} />}
    </>
  );
}

const byId = (id: string) => document.getElementById(id)!;
const press = (key: string, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  (document.activeElement ?? document.body).dispatchEvent(event);
  return event;
};

function mount(onClose: (() => void) | undefined, trap?: boolean) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  act(() => root.render(<Page onClose={onClose} trap={trap} />));
  byId("opener").focus();
  act(() => open(true));
  return () => {
    act(() => root.unmount());
    host.remove();
  };
}

let unmount = () => {};
afterEach(() => unmount());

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

  it("ignores Escape while there's nothing to call, and leaves Tab alone without a trap", () => {
    unmount = mount(undefined, false);
    expect(press("Escape").defaultPrevented).toBe(true);
    expect(byId("first")).toBeTruthy();
    byId("last").focus();
    expect(press("Tab").defaultPrevented).toBe(false);
  });
});
