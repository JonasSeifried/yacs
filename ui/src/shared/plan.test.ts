import { describe, expect, it } from "vitest";
import { describeLimits, dropChoices, isPublicRelay, linkDetail, linkTerms, maxTtlSecs } from "./plan";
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
});

describe("dropChoices", () => {
  it("is null for spaces without links", () => {
    expect(dropChoices(free)).toBeNull();
    expect(dropChoices(null)).toBeNull();
  });

  it("offers what the plan allows, a download and a day by default", () => {
    const owner = dropChoices({ ...free, drops: { max_ttl_secs: 7 * 86_400, max_downloads: 10, max_open: 20 } })!;
    expect(owner.downloads).toEqual([1, 2, 3, 5, 10]);
    expect(owner.ttls.at(-1)).toEqual({ secs: 7 * 86_400, label: "7 days" });
    expect([owner.defaultDownloads, owner.defaultTtlSecs]).toEqual([1, 86_400]);

    const small = dropChoices({ ...free, drops: { max_bytes: 10_000_000, max_ttl_secs: 3000, max_downloads: 4, max_open: 3 } })!;
    expect(small.downloads).toEqual([1, 2, 3, 4]);
    expect(small.ttls.map((t) => t.secs)).toEqual([300, 900, 3000]);
    expect(small.ttls.at(-1)!.label).toBe("50 min");
    expect(small.defaultTtlSecs).toBe(3000);
  });

  it("says what's left of a link", () => {
    const link = { size: 1_200_000, downloads: 3, downloaded: 1, expiresAtMs: 5 * 3600_000 };
    expect(linkDetail(link, 0)).toBe("2 of 3 downloads left · 1.2 MB · ends in 5 h");
    expect(linkDetail({ ...link, downloads: 1, downloaded: 0, size: null }, 0)).toBe("1 download left · uploading · ends in 5 h");
  });

  it("says what a link allows", () => {
    expect(linkTerms(1, 86_400_000)).toBe("can be downloaded once within 1 d");
    expect(linkTerms(3, 3_600_000)).toBe("can be downloaded 3 times within 1 h");
  });
});
