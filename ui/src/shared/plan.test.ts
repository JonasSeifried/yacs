import { describe, expect, it } from "vitest";
import { describeLimits, dropChoices, isPublicRelay, linkDetail, linkTerms, maxTtlSecs, planLine, premiumKeyProblem } from "./plan";
import { formatLeft, formatWhen } from "./time";
import type { ServerConfig, SpaceLimits } from "./types";

const free: SpaceLimits = {
  plan: "free",
  default_ttl_secs: 900,
  max_ttl_secs: 3600,
  max_clip_bytes: 10_000_000,
  daily_transfer_bytes: 500_000_000,
  transfer_used_bytes: 0,
  max_clips: 50,
};

describe("plan", () => {
  it("knows the free relay however it's written", () => {
    expect(isPublicRelay("https://yacs-relay.jonasseifried.com/")).toBe(true);
    expect(isPublicRelay(" https://yacs-relay.jonasseifried.com ")).toBe(true);
    expect(isPublicRelay("https://clip.example.com")).toBe(false);
  });

  it("takes the space's TTL over the relay's", () => {
    const config = { max_ttl_secs: 86_400 } as ServerConfig;
    expect(maxTtlSecs(config, free)).toBe(3600);
    expect(maxTtlSecs(config, null)).toBe(86_400);
    expect(maxTtlSecs(null, null)).toBeUndefined();
  });

  it("describes only limits worth saying", () => {
    expect(describeLimits(free)).toBe("clips up to 10.0 MB, kept up to 1 h, 500.0 MB a day");
    expect(describeLimits({ ...free, plan: "unlimited" })).toBeNull();
    expect(describeLimits(null)).toBeNull();
  });

  it("says which plan a space is on", () => {
    expect(planLine(free)).toBe("Free plan: clips up to 10.0 MB, kept up to 1 h, 500.0 MB a day.");
    expect(planLine({ ...free, plan: "premium" })).toBe("Premium: clips up to 10.0 MB, kept up to 1 h, 500.0 MB a day, for everyone in this space.");
    expect(planLine({ ...free, plan: "unlimited" })).toBeNull();
    expect(planLine({ ...free, plan: "other" })).toBeNull();
    expect(planLine(null)).toBeNull();
  });

  it("tells a premium key from anything else pasted", () => {
    expect(premiumKeyProblem(" yacs_acct_abc ")).toBeNull();
    expect(premiumKeyProblem("")).toContain("Paste");
    expect(premiumKeyProblem("s3cret")).toContain("isn't a premium key");
  });
});

describe("dropChoices", () => {
  it("is null for spaces without links", () => {
    expect(dropChoices(free)).toBeNull();
    expect(dropChoices(null)).toBeNull();
  });

  it("offers what the plan allows, two opens and a day by default", () => {
    const owner = dropChoices({ ...free, drops: { max_ttl_secs: 7 * 86_400, max_downloads: 10, max_open: 20 } })!;
    expect(owner.downloads).toEqual([2, 3, 5, 10]);
    expect(owner.ttls.at(-1)).toEqual({ secs: 7 * 86_400, label: "7 days" });
    expect([owner.defaultDownloads, owner.defaultTtlSecs]).toEqual([2, 86_400]);

    const small = dropChoices({ ...free, drops: { max_bytes: 10_000_000, max_ttl_secs: 3000, max_downloads: 4, max_open: 3 } })!;
    expect(small.downloads).toEqual([2, 3, 4]);

    const one = dropChoices({ ...free, drops: { max_ttl_secs: 3600, max_downloads: 1, max_open: 3 } })!;
    expect([one.downloads, one.defaultDownloads]).toEqual([[1], 1]);
    expect(small.ttls.map((t) => t.secs)).toEqual([300, 900, 3000]);
    expect(small.ttls.at(-1)!.label).toBe("50 min");
    expect(small.defaultTtlSecs).toBe(3000);
  });

  it("says what's left of a link", () => {
    const now = Date.UTC(2026, 11, 10, 9, 0);
    const link = { uploaded: true, size: 1_200_000, downloads: 3, downloaded: 1, expiresAtMs: now + 5 * 3600_000, usedUpAtMs: null };
    expect(linkDetail(link, now, "en-US", "UTC")).toBe("2 of 3 opens left · 1.2 MB · until today 2:00 PM");
    expect(linkDetail({ ...link, downloads: 1, downloaded: 0, uploaded: false }, now, "en-US", "UTC")).toBe(
      "not opened yet · uploading · until today 2:00 PM",
    );
    // A note that doesn't say its size: not the relay's encrypted one either.
    expect(linkDetail({ ...link, size: null }, now, "en-US", "UTC")).toBe("2 of 3 opens left · until today 2:00 PM");
    const opened = { ...link, downloaded: 3, usedUpAtMs: now - 10 * 3600_000 };
    expect(linkDetail(opened, now, "en-US", "UTC")).toBe("Opened yesterday 11:00 PM");
    expect(linkDetail({ ...opened, usedUpAtMs: now + 5 * 60_000 }, now, "en-US", "UTC")).toBe("Opened today 9:05 AM");
    // Out of bytes before anyone had all of it.
    expect(linkDetail({ ...opened, downloaded: 0 }, now, "en-US", "UTC")).toBe("Used up yesterday 11:00 PM");
  });

  it("says what a link allows", () => {
    const now = Date.UTC(2026, 11, 10, 9, 0);
    expect(linkTerms(1, now + 86_400_000, now, "en-US", "UTC")).toBe("can be opened once, until tomorrow 9:00 AM (for another 24 h)");
    expect(linkTerms(3, now + 3_600_000, now, "en-GB", "UTC")).toBe("can be opened 3 times, until today 10:00 (for another 1 h)");
  });
});

describe("formatWhen", () => {
  const now = Date.UTC(2026, 11, 10, 9, 0);

  it("says today and tomorrow, then the day", () => {
    expect(formatWhen(Date.UTC(2026, 11, 10, 23, 49), now, "en-US", "UTC")).toBe("today 11:49 PM");
    expect(formatWhen(Date.UTC(2026, 11, 11, 23, 49), now, "en-US", "UTC")).toBe("tomorrow 11:49 PM");
    expect(formatWhen(Date.UTC(2026, 11, 17, 23, 49), now, "en-GB", "UTC")).toBe("Thu 17 Dec, 23:49");
    expect(formatWhen(Date.UTC(2026, 11, 17, 23, 49), now, "en-US", "UTC")).toBe("Thu 17 Dec, 11:49 PM");
  });

  it("says days and months in English, on the reader's clock", () => {
    expect(formatWhen(Date.UTC(2026, 11, 17, 23, 49), now, "de-DE", "UTC")).toBe("Thu 17 Dec, 23:49");
    expect(formatWhen(Date.UTC(2026, 11, 10, 13, 5), now, "de-DE", "UTC")).toBe("today 13:05");
    expect(formatWhen(Date.UTC(2026, 11, 17, 9, 5), now, "fr-FR", "UTC")).toBe("Thu 17 Dec, 09:05");
    expect(formatWhen(Date.UTC(2026, 11, 17, 9, 5), now, "ar-EG", "UTC")).toBe("Thu 17 Dec, 9:05 AM");
  });

  it("goes by the reader's day, not UTC's", () => {
    // 23:30 UTC is already tomorrow in Berlin.
    expect(formatWhen(Date.UTC(2026, 11, 10, 23, 30), now, "de-DE", "Europe/Berlin")).toBe("tomorrow 00:30");
  });
});

describe("formatLeft", () => {
  it("never says 1 d", () => {
    expect(formatLeft(20_000)).toBe("less than a minute");
    expect(formatLeft(5 * 60_000)).toBe("5 min");
    expect(formatLeft(5 * 3600_000)).toBe("5 h");
    expect(formatLeft(24 * 3600_000)).toBe("24 h");
  });

  it("never says more than is left, to the minute", () => {
    expect(formatLeft(61 * 60_000)).toBe("1 h 1 min");
    expect(formatLeft(70 * 60_000 + 20_000)).toBe("1 h 10 min");
    expect(formatLeft(119 * 60_000)).toBe("1 h 59 min");
    expect(formatLeft(10 * 3600_000 + 59 * 60_000)).toBe("10 h");
    // A day just made, a moment ago.
    expect(formatLeft(24 * 3600_000 - 900)).toBe("24 h");
    expect(formatLeft(24 * 3600_000 - 5 * 60_000)).toBe("23 h");
    expect(formatLeft(47 * 3600_000 + 59 * 60_000)).toBe("47 h");
    expect(formatLeft(7 * 86_400_000)).toBe("7 days");
  });
});
