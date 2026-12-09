import { describe, expect, it } from "vitest";
import { hasNew, newestId, seenAfterShowing } from "./seen";

describe("new clips in other spaces", () => {
  it("records what's there on the first look", () => {
    expect(hasNew("01B", undefined)).toEqual({ dot: false, seen: "01B" });
    expect(hasNew(null, undefined)).toEqual({ dot: false, seen: "" });
  });

  it("dots clips newer than seen", () => {
    expect(hasNew("01C", "01B")).toEqual({ dot: true });
    expect(hasNew("01B", "")).toEqual({ dot: true });
    expect(hasNew("01B", "01B")).toEqual({ dot: false });
    expect(hasNew("01A", "01B")).toEqual({ dot: false });
    expect(hasNew(null, "01B")).toEqual({ dot: false });
  });

  it("only moves seen forward while shown", () => {
    expect(seenAfterShowing("01C", "01B")).toBe("01C");
    expect(seenAfterShowing("01A", "01B")).toBeUndefined();
    expect(seenAfterShowing(null, "01B")).toBeUndefined();
    expect(seenAfterShowing(null, undefined)).toBe("");
    expect(seenAfterShowing("01A", undefined)).toBe("01A");
  });

  it("finds the newest id", () => {
    expect(newestId([])).toBeNull();
    expect(newestId(["01B", "01D", "01C"])).toBe("01D");
  });
});
