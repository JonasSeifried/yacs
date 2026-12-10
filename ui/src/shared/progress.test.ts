import { afterEach, describe, expect, it, vi } from "vitest";
import { ChunkTally, percentDone, phaseText, throttled, transferPhase } from "./progress";

describe("ChunkTally", () => {
  it("counts chunks in flight by the bytes that moved", () => {
    // Three chunks of 100 bytes, 116 sealed each, all in flight at once.
    const tally = new ChunkTally(300);
    expect(tally.done).toBe(0);
    for (const i of [0, 1, 2]) tally.update(i, 29, 116, 100);
    expect(tally.done).toBe(75);
    tally.update(0, 116, 116, 100);
    tally.finish(0, 100);
    expect(tally.done).toBe(150);
    tally.finish(1, 100);
    tally.finish(2, 100);
    expect(tally.done).toBe(300);
  });

  it("takes back what a failed attempt counted", () => {
    const tally = new ChunkTally(100);
    tally.update(0, 116, 116, 100); // all out, but the relay answered 502
    expect(tally.done).toBe(100);
    tally.update(0, 0, 116, 100);
    expect(tally.done).toBe(0);
  });

  it("weighs a chunk by what it carries of the file", () => {
    // A file that's the last 10 bytes of chunk 0 and all of chunk 1 (50 bytes).
    const tally = new ChunkTally(60);
    tally.update(0, 58, 116, 10);
    tally.update(1, 33, 66, 50);
    expect(tally.done).toBe(30);
    tally.finish(0, 10);
    tally.finish(0, 10); // twice changes nothing
    tally.update(0, 0, 116, 10); // nor a late update
    expect(tally.done).toBe(35);
  });

  it("never passes the total", () => {
    const tally = new ChunkTally(10);
    tally.update(0, 500, 26, 10);
    tally.finish(1, 10);
    expect(tally.done).toBe(10);
  });
});

describe("throttled", () => {
  afterEach(() => vi.useRealTimers());

  it("reports at most every interval, and the latest once it goes quiet", () => {
    vi.useFakeTimers();
    const seen: number[] = [];
    const { update, flush } = throttled((d) => seen.push(d), 100);
    update(1);
    update(2);
    update(3);
    expect(seen).toEqual([1]);
    vi.advanceTimersByTime(100);
    expect(seen).toEqual([1, 3]);
    update(4);
    flush();
    expect(seen).toEqual([1, 3, 4]);
    vi.advanceTimersByTime(500);
    expect(seen).toEqual([1, 3, 4]);
  });
});

describe("transferPhase", () => {
  it("starts until bytes move and finishes once all are through", () => {
    expect(transferPhase(0, 40e6)).toBe("starting");
    expect(transferPhase(1, 40e6)).toBe("moving");
    expect(transferPhase(40e6, 40e6)).toBe("finishing");
    expect(transferPhase(0, 0)).toBe("starting");
  });
});

describe("percentDone", () => {
  it("is whole and reaches 100 only when it's all through", () => {
    expect(percentDone(0, 40e6)).toBe(0);
    expect(percentDone(16e6, 40e6)).toBe(40);
    expect(percentDone(40e6 - 1, 40e6)).toBe(99);
    expect(percentDone(40e6, 40e6)).toBe(100);
    expect(percentDone(0, 0)).toBe(100);
  });
});

describe("phaseText", () => {
  it("says what happens before and after the bytes", () => {
    expect(phaseText(0, 40e6)).toBe("starting…");
    expect(phaseText(10e6, 40e6)).toBe("25%");
    expect(phaseText(40e6, 40e6)).toBe("finishing…");
  });
});
