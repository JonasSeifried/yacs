// @vitest-environment jsdom
import { act } from "react";
import { type Root, createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type PremiumActions, PremiumPanel } from "./Premium";
import type { PremiumView, SpaceLimits } from "./types";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const free: SpaceLimits = {
  plan: "free",
  default_ttl_secs: 900,
  max_ttl_secs: 3600,
  max_clip_bytes: 10_000_000,
  daily_transfer_bytes: 500_000_000,
  transfer_used_bytes: 0,
  max_clips: 50,
};
const premium: SpaceLimits = {
  ...free,
  plan: "premium",
  max_ttl_secs: 7 * 86_400,
  max_clip_bytes: 5_000_000_000,
  daily_transfer_bytes: 20_000_000_000,
};
const KEY = "yacs_acct_abc";

function view(attached: PremiumView["attached"], spaces = 1): PremiumView {
  return { id: "k_1", spaces, untilMs: null, ended: false, attached };
}

let root: Root | null = null;
let host: HTMLElement;

function render(limits: SpaceLimits | null, available: boolean, actions: PremiumActions, onChanged = () => {}) {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  act(() => root!.render(<PremiumPanel limits={limits} available={available} actions={actions} onChanged={onChanged} />));
}

function button(text: string): HTMLButtonElement {
  const found = [...host.querySelectorAll("button")].find((b) => b.textContent === text);
  if (!found) throw new Error(`no button ${text} in ${host.innerHTML}`);
  return found;
}

async function click(text: string) {
  await act(async () => button(text).click());
}

function type(value: string) {
  const input = host.querySelector("input")!;
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setter.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

/** Enter in the key field, like the Upgrade button. */
async function submit() {
  const input = host.querySelector("input")!;
  await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
}

function actions(overrides: Partial<PremiumActions> = {}): PremiumActions {
  return {
    status: vi.fn(async () => view([])),
    upgrade: vi.fn(async () => view([{ id: "t1", name: "Home", this: true }])),
    downgrade: vi.fn(async () => view([])),
    ...overrides,
  };
}

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  host?.remove();
});

describe("PremiumPanel", () => {
  it("offers an upgrade only where the relay takes premium keys", () => {
    render(free, false, actions());
    expect(host.textContent).toContain("Free plan: clips up to 10.0 MB");
    expect(host.textContent).not.toContain("Upgrade to Premium");
    act(() => root!.unmount());
    render(free, true, actions());
    expect(host.textContent).toContain("Upgrade to Premium…");
    act(() => root!.unmount());
    render({ ...free, plan: "unlimited" }, true, actions());
    expect(host.textContent).toBe("");
  });

  it("upgrades with a key that has a slot left, and forgets the key", async () => {
    const onChanged = vi.fn();
    const acts = actions();
    render(free, true, acts, onChanged);
    await click("Upgrade to Premium…");
    // No password field in a form, which browsers would offer to save.
    expect(host.querySelector("form")).toBeNull();
    expect(host.querySelector("input")!.type).toBe("text");
    type("not a key");
    await submit();
    expect(host.textContent).toContain("That isn't a premium key");
    expect(acts.status).not.toHaveBeenCalled();
    type(`  ${KEY} `);
    await submit();
    expect(acts.upgrade).toHaveBeenCalledWith(`  ${KEY} `, null);
    expect(onChanged).toHaveBeenCalled();
    expect(host.textContent).toContain("premium now, for everyone in it");
    expect(host.querySelector("input")).toBeNull();
  });

  it("offers to move premium from one of the key's spaces when it has no slot left", async () => {
    const acts = actions({
      status: vi.fn(async () =>
        view([
          { id: "t1", name: "Work", this: false },
          { id: "t2", name: null, this: false },
        ], 2),
      ),
    });
    render(free, true, acts);
    await click("Upgrade to Premium…");
    type(KEY);
    await submit();
    expect(acts.upgrade).not.toHaveBeenCalled();
    expect(host.textContent).toContain("“Work”");
    expect(host.textContent).toContain("a space not on this device (t2)");
    await act(async () => host.querySelectorAll<HTMLButtonElement>(".premium-spaces button")[1].click());
    expect(acts.upgrade).toHaveBeenCalledWith(KEY, "t2");
    expect(host.textContent).toContain("Premium moved here from the other space.");
  });

  it("says when a key has ended, and shows the relay's reason", async () => {
    render(free, true, actions({ status: vi.fn(async () => ({ ...view([]), ended: true })) }));
    await click("Upgrade to Premium…");
    type(KEY);
    await submit();
    expect(host.textContent).toContain("This premium key has ended.");
    act(() => root!.unmount());
    render(free, true, actions({ upgrade: vi.fn(async () => Promise.reject(new Error("This space is premium with another key already."))) }));
    await click("Upgrade to Premium…");
    type(KEY);
    await submit();
    expect(host.textContent).toContain("premium with another key already");
  });

  it("shows the badge on a premium space and removes premium with the key", async () => {
    const onChanged = vi.fn();
    const acts = actions();
    render(premium, true, acts, onChanged);
    expect(host.querySelector(".premium-badge")?.textContent).toBe("Premium");
    expect(host.textContent).toContain("Premium: clips up to 5.0 GB, kept up to 7 d, 20.0 GB a day, for everyone in this space.");
    await click("Remove premium…");
    type(KEY);
    await submit();
    expect(acts.downgrade).toHaveBeenCalledWith(KEY);
    expect(onChanged).toHaveBeenCalled();
    expect(host.textContent).toContain("free plan again");
  });
});
