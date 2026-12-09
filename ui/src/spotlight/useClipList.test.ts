import { describe, expect, it } from "vitest";
import { acceptList } from "./useClipList";

describe("acceptList", () => {
  it("takes a newer list for the space shown", () => {
    expect(acceptList({ space: "a", seq: 0 }, { space: "a", seq: 1 })).toBe(true);
    expect(acceptList({ space: "a", seq: 3 }, { space: "a", seq: 5 })).toBe(true);
  });

  it("drops a list older than the one shown", () => {
    // Request 2 came back first and was applied; request 1 arrives late.
    expect(acceptList({ space: "a", seq: 2 }, { space: "a", seq: 1 })).toBe(false);
    expect(acceptList({ space: "a", seq: 2 }, { space: "a", seq: 2 })).toBe(false);
  });

  it("drops a list for a space no longer shown", () => {
    expect(acceptList({ space: "b", seq: 0 }, { space: "a", seq: 1 })).toBe(false);
    expect(acceptList({ space: null, seq: 0 }, { space: "a", seq: 1 })).toBe(false);
  });
});
