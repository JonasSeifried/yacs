import { describe, expect, it } from "vitest";
import { cycleSpace, shortcutSpace, tabsWithOverflow } from "./tabs";

const spaces = ["a", "b", "c"].map((id) => ({ id }));
const key = (code: string, mods: Partial<KeyboardEvent> = {}) => ({
  key: code.replace("Digit", ""),
  code,
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  ...mods,
});

describe("shortcutSpace", () => {
  it("picks by place with ⌘ on a Mac and Ctrl elsewhere", () => {
    expect(shortcutSpace(key("Digit1", { metaKey: true }), "macos", spaces)).toBe("a");
    expect(shortcutSpace(key("Digit3", { metaKey: true }), "macos", spaces)).toBe("c");
    expect(shortcutSpace(key("Digit2", { ctrlKey: true }), "windows", spaces)).toBe("b");
    expect(shortcutSpace(key("Digit2", { ctrlKey: true }), "linux", spaces)).toBe("b");
    expect(shortcutSpace(key("Digit2", { ctrlKey: true }), "macos", spaces)).toBeNull();
    expect(shortcutSpace(key("Digit2", { metaKey: true }), "windows", spaces)).toBeNull();
  });

  it("ignores other keys, modifiers and missing spaces", () => {
    expect(shortcutSpace(key("Digit4", { metaKey: true }), "macos", spaces)).toBeNull();
    expect(shortcutSpace(key("Digit0", { metaKey: true }), "macos", spaces)).toBeNull();
    expect(shortcutSpace(key("Digit1"), "macos", spaces)).toBeNull();
    expect(shortcutSpace(key("Digit1", { metaKey: true, shiftKey: true }), "macos", spaces)).toBeNull();
    expect(shortcutSpace(key("Digit1", { metaKey: true, altKey: true }), "macos", spaces)).toBeNull();
    expect(shortcutSpace({ ...key("KeyV", { metaKey: true }), key: "v" }, "macos", spaces)).toBeNull();
  });

  it("goes by the digit row on any layout", () => {
    // French AZERTY: ⌘1 types "&".
    expect(shortcutSpace({ ...key("Digit1", { metaKey: true }), key: "&" }, "macos", spaces)).toBe("a");
    // The number pad.
    expect(shortcutSpace({ ...key("Numpad2", { ctrlKey: true }), key: "2" }, "windows", spaces)).toBe("b");
  });
});

describe("tabsWithOverflow", () => {
  const ids = (xs: { space: string; n: number }[]) => xs.map((x) => `${x.n}:${x.space}`);

  it("shows up to five as tabs", () => {
    expect(ids(tabsWithOverflow(["a"]).tabs)).toEqual(["1:a"]);
    const five = tabsWithOverflow(["a", "b", "c", "d", "e"]);
    expect(ids(five.tabs)).toEqual(["1:a", "2:b", "3:c", "4:d", "5:e"]);
    expect(five.more).toEqual([]);
  });

  it("puts the rest behind More", () => {
    const six = tabsWithOverflow(["a", "b", "c", "d", "e", "f"]);
    expect(ids(six.tabs)).toEqual(["1:a", "2:b", "3:c", "4:d"]);
    expect(ids(six.more)).toEqual(["5:e", "6:f"]);
    expect(tabsWithOverflow([])).toEqual({ tabs: [], more: [] });
  });
});

describe("cycleSpace", () => {
  const tab = (mods: Partial<KeyboardEvent> = {}) => ({ ...key("Tab"), key: "Tab", ...mods });
  it("goes round with Ctrl+Tab and Ctrl+Shift+Tab", () => {
    expect(cycleSpace(tab({ ctrlKey: true }), "windows", spaces, "a")).toBe("b");
    expect(cycleSpace(tab({ ctrlKey: true }), "macos", spaces, "c")).toBe("a");
    expect(cycleSpace(tab({ ctrlKey: true, shiftKey: true }), "linux", spaces, "a")).toBe("c");
    expect(cycleSpace(tab({ ctrlKey: true }), "windows", spaces, null)).toBe("b");
  });

  it("takes ⌘⇧] and ⌘⇧[ on a Mac only", () => {
    expect(cycleSpace(key("BracketRight", { metaKey: true, shiftKey: true }), "macos", spaces, "b")).toBe("c");
    expect(cycleSpace(key("BracketLeft", { metaKey: true, shiftKey: true }), "macos", spaces, "b")).toBe("a");
    expect(cycleSpace(key("BracketLeft", { ctrlKey: true, shiftKey: true }), "windows", spaces, "b")).toBeNull();
  });

  it("leaves plain Tab, and a single space, alone", () => {
    expect(cycleSpace(tab(), "macos", spaces, "a")).toBeNull();
    expect(cycleSpace(tab({ shiftKey: true }), "macos", spaces, "a")).toBeNull();
    expect(cycleSpace(tab({ ctrlKey: true }), "macos", [{ id: "a" }], "a")).toBeNull();
  });
});
