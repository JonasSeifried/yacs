// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import {
  PREVIEW_HTML_BYTES,
  PREVIEW_TEXT_CHARS,
  clipIcon,
  clipTitle,
  cutText,
  htmlFitsPreview,
  previewDocument,
  previewKind,
  stripMarkdown,
} from "./clip";
import type { ClipView } from "./types";

function clip(fields: Partial<ClipView>): ClipView {
  return {
    meta: { id: "01J", created_at_ms: 0, expires_at_ms: 0, size: 10 },
    deviceName: "MacBook",
    text: null,
    textTruncated: false,
    html: null,
    hasHtml: fields.html != null,
    rtf: false,
    image: null,
    files: [],
    emptyFolders: [],
    ...fields,
  };
}

const image = { mime: "image/png", size: 100, width: 1280, height: 720 };

describe("clipIcon", () => {
  it("tells links, formatted text and plain text apart", () => {
    expect(clipIcon(clip({ text: " https://example.com/a?b=c \n" }))).toBe("link");
    expect(clipIcon(clip({ text: "see https://example.com" }))).toBe("text");
    expect(clipIcon(clip({ text: "Hello", html: "<b>Hello</b>" }))).toBe("formatted");
    expect(clipIcon(clip({ rtf: true }))).toBe("formatted");
    // HTML too large to preview is still formatted text.
    expect(clipIcon(clip({ hasHtml: true }))).toBe("formatted");
  });

  it("shows images and files", () => {
    expect(clipIcon(clip({ image }))).toBe("image");
    expect(clipIcon(clip({ text: "Word rendering", image }))).toBe("text");
    expect(clipIcon(clip({ files: [{ name: "a.png", mime: "image/png", size: 1 }] }))).toBe("image");
    expect(clipIcon(clip({ files: [{ name: "a.pdf", mime: "application/pdf", size: 1 }] }))).toBe("file");
  });
});

describe("clipTitle", () => {
  it("collapses whitespace and caps long text", () => {
    expect(clipTitle(clip({ text: "  Meeting\n\n notes\tfor Thursday  " }))).toBe("Meeting notes for Thursday");
    const title = clipTitle(clip({ text: "a".repeat(500) }));
    expect(title).toHaveLength(121);
    expect(title.endsWith("…")).toBe(true);
  });

  it("describes clips without text", () => {
    expect(clipTitle(clip({ image }))).toBe("Image · 1280×720");
    expect(clipTitle(clip({ image: { ...image, width: null, height: null } }))).toBe("Image");
    expect(clipTitle(clip({ rtf: true, text: "  " }))).toBe("Formatted text");
    expect(clipTitle(clip({ hasHtml: true }))).toBe("Formatted text");
    expect(clipTitle(clip({}))).toBe("Empty clip");
  });

  it("names the files", () => {
    const pdf = { name: "report.pdf", mime: "application/pdf", size: 1 };
    const zip = { name: "photos.zip", mime: "application/zip", size: 1 };
    expect(clipTitle(clip({ files: [pdf], text: "see attached" }))).toBe("report.pdf");
    expect(clipTitle(clip({ files: [pdf, zip] }))).toBe("2 files: report.pdf, photos.zip");
    const inFolder = (name: string) => ({ name, mime: "image/jpeg", size: 1 });
    expect(clipTitle(clip({ files: [inFolder("Photos/a.jpg"), inFolder("Photos/b/c.jpg")] }))).toBe("Photos");
    expect(clipTitle(clip({ files: [inFolder("Photos/a.jpg"), pdf] }))).toBe("2 items: Photos, report.pdf");
    expect(clipTitle(clip({ emptyFolders: ["Blank"] }))).toBe("Blank");
    expect(previewKind(clip({ emptyFolders: ["Blank"] }))).toBe("files");
  });

  it("drops Markdown from formatted text only", () => {
    const html = "<p><b>op apps:</b> Settings</p>";
    expect(clipTitle(clip({ hasHtml: true, html, text: "**op apps:** Settings" }))).toBe("op apps: Settings");
    expect(clipTitle(clip({ text: "**op apps:** Settings" }))).toBe("**op apps:** Settings");
    const code = '<pre><code>if __name__ == "__main__":</code></pre>';
    expect(clipTitle(clip({ hasHtml: true, html: code, text: 'if __name__ == "__main__":' }))).toBe('if __name__ == "__main__":');
  });
});

describe("stripMarkdown", () => {
  it("removes marks that hug their text", () => {
    expect(stripMarkdown("## Plan\n- **bold** and *it* and `code`")).toBe("Plan\nbold and it and code");
    expect(stripMarkdown("> see [the docs](https://x.y/z) ~~old~~ __u__")).toBe("see the docs old __u__");
    expect(stripMarkdown("- [x] done\n* item")).toBe("done\nitem");
    expect(stripMarkdown("[link](http://a.b/c_(d)) end")).toBe("link end");
  });

  it("leaves code and arithmetic alone", () => {
    expect(stripMarkdown("f(*args, **kwargs)")).toBe("f(*args, **kwargs)");
    expect(stripMarkdown("2 * 3 * 4")).toBe("2 * 3 * 4");
    expect(stripMarkdown("snake_case_name")).toBe("snake_case_name");
    expect(stripMarkdown("x**2 + y**2")).toBe("x**2 + y**2");
    expect(stripMarkdown("__init__.py and a__b__c")).toBe("__init__.py and a__b__c");
    expect(stripMarkdown("10. Oktober 2026")).toBe("10. Oktober 2026");
  });
});

describe("previewKind", () => {
  it("prefers formatted text, then text, then the image", () => {
    expect(previewKind(clip({ text: "hi", html: "<b>hi</b>", image }))).toBe("html");
    expect(previewKind(clip({ text: "hi", image }))).toBe("text");
    expect(previewKind(clip({ html: '<img src="https://example.com/cat.png">', image }))).toBe("image");
    expect(previewKind(clip({ html: "<b>only html</b>" }))).toBe("html");
    expect(previewKind(clip({ rtf: true }))).toBe("none");
    expect(previewKind(clip({ text: "hi", files: [{ name: "a.png", mime: "image/png", size: 1 }] }))).toBe("files");
  });
});

describe("previewDocument", () => {
  it("strips scripts, handlers and javascript: links", () => {
    const doc = previewDocument(
      `<b>hi</b><script>alert(1)</script><img src="x" onerror="alert(2)"><a href="javascript:alert(3)">x</a><form><input></form>`,
    );
    const body = doc.slice(doc.indexOf("<body>"));
    expect(body).toContain("<b>hi</b>");
    expect(body).not.toMatch(/script|onerror|javascript:|<form|<input/i);
  });

  it("forbids all network requests", () => {
    const doc = new DOMParser().parseFromString(previewDocument("<p>x</p>"), "text/html");
    const csp = doc.querySelector('meta[http-equiv="Content-Security-Policy"]')?.getAttribute("content");
    expect(csp).toBe("default-src 'none'; style-src 'unsafe-inline'; img-src data:");
  });

  it("keeps a meta refresh or CSP override out of the body", () => {
    const body = previewDocument(`<meta http-equiv="refresh" content="0;url=https://evil.example"><base href="https://evil.example/">`);
    expect(body.slice(body.indexOf("<body>"))).not.toMatch(/<meta|<base/i);
  });
});

describe("preview limits", () => {
  it("cuts text by characters, not UTF-16 units", () => {
    expect(cutText("short")).toEqual({ text: "short", cut: false });
    const long = "é😀".repeat(PREVIEW_TEXT_CHARS);
    const { text, cut } = cutText(long);
    expect(cut).toBe(true);
    expect(Array.from(text)).toHaveLength(PREVIEW_TEXT_CHARS);
    expect(long.startsWith(text)).toBe(true);
    expect(cutText("x".repeat(PREVIEW_TEXT_CHARS)).cut).toBe(false);
  });

  it("leaves out HTML too big to render, by its UTF-8 size", () => {
    expect(htmlFitsPreview("<b>hi</b>")).toBe(true);
    expect(htmlFitsPreview("x".repeat(PREVIEW_HTML_BYTES))).toBe(true);
    expect(htmlFitsPreview("x".repeat(PREVIEW_HTML_BYTES + 1))).toBe(false);
    // Two bytes each in UTF-8, one unit in JS.
    expect(htmlFitsPreview("é".repeat(PREVIEW_HTML_BYTES / 2 + 1))).toBe(false);
  });
});
