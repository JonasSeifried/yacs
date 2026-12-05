import { describe, expect, it } from "vitest";
import { crc32, zipBlob, zipInto, zipSize, ZipWriter } from "./zip";

const text = (s: string) => new TextEncoder().encode(s);

describe("zip", () => {
  it("computes the standard CRC-32", () => {
    expect(crc32(text("123456789"))).toBe(0xcbf43926);
    expect(crc32(text("6789"), crc32(text("12345")))).toBe(0xcbf43926);
  });

  it("is exactly as long as computed, with a readable central directory", async () => {
    const files = [
      { path: "Fotos/Strand ü.jpg", data: text("hello") },
      { path: "Fotos/empty", data: new Uint8Array() },
      { path: "a.txt", data: text("abc") },
    ];
    const blob = zipBlob(files);
    const bytes = new Uint8Array(await blob.arrayBuffer());
    expect(bytes.length).toBe(zipSize(files.map((f) => ({ path: f.path, size: f.data.length }))));
    const view = new DataView(bytes.buffer);
    const end = bytes.length - 22;
    expect(view.getUint32(end, true)).toBe(0x06054b50);
    expect(view.getUint16(end + 10, true)).toBe(3);
    let at = view.getUint32(end + 16, true);
    for (const f of files) {
      expect(view.getUint32(at, true)).toBe(0x02014b50);
      expect(view.getUint32(at + 16, true)).toBe(crc32(f.data));
      expect(view.getUint32(at + 24, true)).toBe(f.data.length);
      const nameLen = view.getUint16(at + 28, true);
      expect(new TextDecoder().decode(bytes.subarray(at + 46, at + 46 + nameLen))).toBe(f.path);
      const local = view.getUint32(at + 42, true);
      expect(view.getUint32(local, true)).toBe(0x04034b50);
      const data = local + 30 + view.getUint16(local + 26, true);
      expect(bytes.subarray(data, data + f.data.length)).toEqual(f.data);
      at += 46 + nameLen;
    }
  });

  it("switches to ZIP64 only for sizes past 4 GB", () => {
    const small = zipSize([{ path: "a", size: 10 }]);
    expect(small).toBe(30 + 1 + 10 + 16 + 46 + 1 + 22);
    const big = new ZipWriter([{ path: "a", size: 5e9 }, { path: "b", size: 1 }]);
    // A Zip64 extra in a's local header, 8-byte descriptor sizes, a 64-bit size extra, a 64-bit offset for b, and the ZIP64 end.
    expect(big.size).toBe(30 + 1 + 20 + 5e9 + 24 + 30 + 1 + 1 + 16 + (46 + 1 + 20) + (46 + 1 + 12) + 76 + 22);
    const header = new DataView(big.header(0).buffer);
    expect(header.byteLength).toBe(30 + 1 + 20);
    expect([header.getUint16(28, true), header.getUint16(31, true)]).toEqual([20, 0x0001]);
    expect(big.header(1).length).toBe(30 + 1);
    expect(big.footer(0).length).toBe(24);
    expect(big.end().length).toBe(46 + 1 + 20 + 46 + 1 + 12 + 76 + 22);
  });

  it("cuts a stream of files into the same zip, empty files included", async () => {
    const files = [
      { path: "D/empty1", data: new Uint8Array() },
      { path: "D/a", data: text("hello") },
      { path: "D/empty2", data: new Uint8Array() },
      { path: "D/b", data: text("world!") },
      { path: "D/empty3", data: new Uint8Array() },
      { path: "D/folder", data: new Uint8Array(), folder: true },
    ];
    const when = new Date(2026, 0, 2, 3, 4, 6);
    const expected = new Uint8Array(await zipBlobAt(files, when).arrayBuffer());
    const zip = new ZipWriter(files.map((f) => ({ path: f.path, size: f.data.length, folder: f.folder })), when);
    const parts: Uint8Array[] = [];
    const into = zipInto(zip, files.map((f) => f.data.length), async (b) => void parts.push(b.slice()));
    // Chunks that don't line up with the files.
    for (const chunk of ["hel", "low", "orld!"]) await into.write(text(chunk));
    await into.end();
    const got = new Uint8Array(await new Blob(parts as Uint8Array<ArrayBuffer>[]).arrayBuffer());
    expect(got).toEqual(expected);
    expect(got.length).toBe(zip.size);
  });
});

function zipBlobAt(files: { path: string; data: Uint8Array; folder?: boolean }[], when: Date): Blob {
  const zip = new ZipWriter(files.map((f) => ({ path: f.path, size: f.data.length, folder: f.folder })), when);
  const parts = files.flatMap((f, i) => [zip.header(i), zip.data(i, f.data), zip.footer(i)]);
  return new Blob([...parts, zip.end()] as Uint8Array<ArrayBuffer>[]);
}
