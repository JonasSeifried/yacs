import { describe, expect, it } from "vitest";
import { RelayError } from "../platform/relay";
import type { DropPreview, DropStatus } from "../shared/types";
import { decodeOpened, dropError, encodeOpened, lastOpen, lastOpenNote, opensText, previewSummary, sender } from "./drop";

const preview = (p: Partial<DropPreview>): DropPreview => ({ kind: "text", bytes: 0, chars: 0, files: 0, from: null, ...p });

describe("previewSummary", () => {
  it("says what was sent, and by whom if they said", () => {
    expect(previewSummary(preview({ kind: "text", chars: 75, from: "Alex" }))).toBe("Alex sent you a text · 75 characters");
    expect(previewSummary(preview({ kind: "image", bytes: 2_300_000 }))).toBe("Someone sent you an image · 2.3 MB");
    expect(previewSummary(preview({ kind: "files", files: 3, bytes: 12_000_000 }))).toBe("Someone sent you 3 files · 12.0 MB");
    expect(previewSummary(preview({ kind: "files", files: 1, bytes: 1000, from: "  " }))).toBe("Someone sent you a file · 1.0 KB");
  });

  it("says no size without a preview: the relay's is the encrypted one", () => {
    expect(previewSummary(null)).toBe("Someone sent you something");
  });
});

describe("opensText", () => {
  const now = Date.UTC(2026, 11, 10, 9, 0);
  const status: DropStatus = { expires_at_ms: now + 3600_000, downloads: 3, downloaded: 1, ready: true };

  it("opens any link, and says until when", () => {
    expect(opensText(status, now, "en-US", "UTC")).toBe("You can open it twice, until today 10:00 AM.");
    expect(opensText({ ...status, downloaded: 2 }, now, "en-US", "UTC")).toBe("You can open it once, until today 10:00 AM.");
    expect(lastOpen({ ...status, downloaded: 2 })).toBe(true);
    expect(lastOpen(status)).toBe(false);
  });
});

describe("lastOpenNote", () => {
  it("says it's used up once all of it is here", () => {
    expect(lastOpenNote(false, false)).toEqual({
      lead: "Last open.",
      text: "This link is now used up. Copy or save this before you leave the page.",
    });
    expect(lastOpenNote(true, false).text).toBe("Download it now: this link can't be opened again.");
    expect(lastOpenNote(true, true).text).toBe("Downloaded. This link is now used up.");
  });

  it("names the sender if they gave a name", () => {
    expect(sender(preview({ from: " Alex " }))).toBe("Alex");
    expect(sender(preview({ from: "" }))).toBe("Someone");
    expect(sender(null)).toBe("Someone");
  });
});

describe("dropError", () => {
  it("explains a link that isn't there", () => {
    expect(dropError(new RelayError("Relay error 404: This link doesn't exist.", false, 404))).toMatch(/^This link doesn't exist\./);
  });

  it("keeps the relay's reason for a link that's gone", () => {
    expect(dropError(new RelayError("This link was used up.", false, 410))).toBe("This link was used up.");
  });

  it("reads anything else", () => {
    expect(dropError(new Error("offline"))).toBe("offline");
    expect(dropError("odd")).toBe("odd");
  });
});

describe("kept content", () => {
  it("survives a round trip, bytes included", () => {
    const meta = { id: "a", created_at_ms: 1, expires_at_ms: 2, size: 3 };
    const clip = { created_at_ms: 1, device_name: "", items: [{ Text: "hi ü" }, { Image: { mime: "image/png", data: new Uint8Array([0, 255, 7]) } }] };
    const back = decodeOpened(encodeOpened({ meta, clip, usedUp: true })!)!;
    expect(back.usedUp).toBe(true);
    expect(back.clip.items[0]).toEqual({ Text: "hi ü" });
    const image = back.clip.items[1] as { Image: { data: Uint8Array } };
    expect(Array.from(image.Image.data)).toEqual([0, 255, 7]);
  });

  it("keeps nothing too big", () => {
    const clip = { created_at_ms: 1, device_name: "", items: [{ Text: "x".repeat(2_100_000) }] };
    expect(encodeOpened({ meta: { id: "a", created_at_ms: 1, expires_at_ms: 2, size: 3 }, clip, usedUp: false })).toBeNull();
    expect(decodeOpened("{")).toBeNull();
  });
});

describe("DropView", () => {
  // What a stranger sent is shown as text or an image, never as a page.
  const sources = import.meta.glob("./DropView.tsx", { query: "?raw", import: "default", eager: true }) as Record<string, string>;

  it("never renders markup from the sender", () => {
    const source = sources["./DropView.tsx"];
    expect(source).toBeTruthy();
    expect(source).not.toMatch(/dangerouslySetInnerHTML|innerHTML|srcDoc|<iframe/);
  });
});
