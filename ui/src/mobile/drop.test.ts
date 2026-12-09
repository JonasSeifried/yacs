import { describe, expect, it } from "vitest";
import { RelayError } from "../platform/relay";
import { dropError, dropSummary, untilText } from "./drop";

describe("dropSummary", () => {
  const now = Date.UTC(2026, 11, 9, 12, 0);
  const meta = { id: "a", created_at_ms: now, expires_at_ms: now + 2 * 3600_000 + 5 * 60_000, size: 2_300_000 };

  it("says how big it is and until when it works", () => {
    expect(dropSummary(meta, now, "en-GB", "UTC")).toBe("2.3 MB · works until 14:05");
  });

  it("names the day when it's not today", () => {
    expect(untilText(now + 86_400_000, now, "en-GB", "UTC")).toBe("Thu 12:00");
    expect(untilText(now + 14 * 86_400_000, now, "en-GB", "UTC")).toBe("23 Dec, 12:00");
  });
});

describe("dropError", () => {
  it("explains a link that isn't there", () => {
    expect(dropError(new RelayError("Relay error 404: This link doesn't exist.", false, 404))).toMatch(/^This link doesn't exist\./);
  });

  it("keeps the relay's reason for a link that's gone", () => {
    expect(dropError(new RelayError("This link was used up.", false, 410))).toBe("This link was used up.");
  });
});
