// A store-only zip, written as it streams: each file's CRC goes into a data
// descriptor after it, so nothing has to be held. Its exact size is known up
// front (the service worker's download needs it). ZIP64 only where a size or
// offset needs it, since macOS's Archive Utility is fussy about it.

const MAX32 = 0xffffffff;
const LOCAL = 30;
const CENTRAL = 46;
const END = 22;
const END64 = 56 + 20;
/** A local header's Zip64 extra field: it tells readers the data descriptor has 8-byte sizes. */
const LOCAL64 = 4 + 16;

export interface ZipEntry {
  /** `/`-separated, already safe; a folder's without the final `/`. */
  path: string;
  size: number;
  /** An (empty) folder, of size 0. */
  folder?: boolean;
}

const encoder = new TextEncoder();

interface Planned {
  name: Uint8Array;
  folder: boolean;
  size: number;
  offset: number;
  /** Size needs 64 bits: 8-byte descriptor sizes. */
  big: boolean;
}

function plan(entries: ZipEntry[]) {
  let offset = 0;
  const planned: Planned[] = entries.map(({ path, size, folder = false }) => {
    const name = encoder.encode(folder ? `${path}/` : path);
    const entry = { name, folder, size, offset, big: size >= MAX32 };
    offset += LOCAL + name.length + (entry.big ? LOCAL64 : 0) + size + (entry.big ? 24 : 16);
    return entry;
  });
  let central = 0;
  for (const e of planned) central += CENTRAL + e.name.length + extraLen(e);
  const zip64 = planned.length >= 0xffff || offset >= MAX32 || central >= MAX32;
  return { planned, centralAt: offset, central, total: offset + central + END + (zip64 ? END64 : 0), zip64 };
}

function extraLen(e: Planned): number {
  const fields = (e.big ? 2 : 0) + (e.offset >= MAX32 ? 1 : 0);
  return fields ? 4 + fields * 8 : 0;
}

/** The zip's length in bytes. */
export function zipSize(entries: ZipEntry[]): number {
  return plan(entries).total;
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

export function crc32(bytes: Uint8Array, crc = 0): number {
  let c = ~crc >>> 0;
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return ~c >>> 0;
}

class Out {
  readonly bytes: Uint8Array;
  private view: DataView;
  private at = 0;
  constructor(len: number) {
    this.bytes = new Uint8Array(len);
    this.view = new DataView(this.bytes.buffer);
  }
  u16(v: number) {
    this.view.setUint16(this.at, v, true);
    this.at += 2;
  }
  u32(v: number) {
    this.view.setUint32(this.at, v >>> 0, true);
    this.at += 4;
  }
  u64(v: number) {
    this.view.setBigUint64(this.at, BigInt(v), true);
    this.at += 8;
  }
  raw(b: Uint8Array) {
    this.bytes.set(b, this.at);
    this.at += b.length;
  }
}

/** Bit 3: CRC and sizes follow in a data descriptor. Bit 11: UTF-8 names. */
const FLAGS = 0x0808;

/**
 * Writes a zip of `entries` in order: per file `header(i)`, its bytes
 * (through `data`), then `footer(i)`; `end()` last.
 */
export class ZipWriter {
  private readonly plan: ReturnType<typeof plan>;
  private readonly crcs: number[];
  private readonly time: number;
  private readonly date: number;

  constructor(entries: ZipEntry[], when = new Date()) {
    this.plan = plan(entries);
    this.crcs = entries.map(() => 0);
    const year = Math.max(1980, when.getFullYear());
    this.time = (when.getHours() << 11) | (when.getMinutes() << 5) | (when.getSeconds() >> 1);
    this.date = ((year - 1980) << 9) | ((when.getMonth() + 1) << 5) | when.getDate();
  }

  get size(): number {
    return this.plan.total;
  }

  header(i: number): Uint8Array {
    const e = this.plan.planned[i];
    const out = new Out(LOCAL + e.name.length + (e.big ? LOCAL64 : 0));
    out.u32(0x04034b50);
    out.u16(e.big || e.offset >= MAX32 ? 45 : 20);
    out.u16(FLAGS);
    out.u16(0); // stored
    out.u16(this.time);
    out.u16(this.date);
    out.u32(0); // CRC and sizes: in the descriptor
    out.u32(e.big ? MAX32 : 0);
    out.u32(e.big ? MAX32 : 0);
    out.u16(e.name.length);
    out.u16(e.big ? LOCAL64 : 0);
    out.raw(e.name);
    if (e.big) {
      out.u16(0x0001); // Zip64: sizes follow in the descriptor
      out.u16(16);
      out.u64(0);
      out.u64(0);
    }
    return out.bytes;
  }

  /** Passes file `i`'s bytes through, noting their CRC. */
  data(i: number, bytes: Uint8Array): Uint8Array {
    this.crcs[i] = crc32(bytes, this.crcs[i]);
    return bytes;
  }

  footer(i: number): Uint8Array {
    const e = this.plan.planned[i];
    const out = new Out(e.big ? 24 : 16);
    out.u32(0x08074b50);
    out.u32(this.crcs[i]);
    if (e.big) {
      out.u64(e.size);
      out.u64(e.size);
    } else {
      out.u32(e.size);
      out.u32(e.size);
    }
    return out.bytes;
  }

  end(): Uint8Array {
    const { planned, centralAt, central, zip64 } = this.plan;
    const out = new Out(central + END + (zip64 ? END64 : 0));
    planned.forEach((e, i) => {
      const big = e.big || e.offset >= MAX32;
      out.u32(0x02014b50);
      out.u16(big ? 45 : 20); // made by: MS-DOS, so no Unix modes
      out.u16(big ? 45 : 20);
      out.u16(FLAGS);
      out.u16(0);
      out.u16(this.time);
      out.u16(this.date);
      out.u32(this.crcs[i]);
      out.u32(e.big ? MAX32 : e.size);
      out.u32(e.big ? MAX32 : e.size);
      out.u16(e.name.length);
      out.u16(extraLen(e));
      out.u16(0); // comment
      out.u16(0); // disk
      out.u16(0); // internal attributes
      out.u32(e.folder ? 0x10 : 0); // external attributes: MS-DOS folder bit
      out.u32(e.offset >= MAX32 ? MAX32 : e.offset);
      out.raw(e.name);
      if (extraLen(e)) {
        out.u16(0x0001);
        out.u16(extraLen(e) - 4);
        if (e.big) {
          out.u64(e.size);
          out.u64(e.size);
        }
        if (e.offset >= MAX32) out.u64(e.offset);
      }
    });
    const count = planned.length;
    if (zip64) {
      const end64At = centralAt + central;
      out.u32(0x06064b50);
      out.u64(44);
      out.u16(45);
      out.u16(45);
      out.u32(0);
      out.u32(0);
      out.u64(count);
      out.u64(count);
      out.u64(central);
      out.u64(centralAt);
      out.u32(0x07064b50);
      out.u32(0);
      out.u64(end64At);
      out.u32(1);
    }
    out.u32(0x06054b50);
    out.u16(0);
    out.u16(0);
    out.u16(Math.min(count, 0xffff));
    out.u16(Math.min(count, 0xffff));
    out.u32(zip64 ? MAX32 : central);
    out.u32(zip64 ? MAX32 : centralAt);
    out.u16(0);
    return out.bytes;
  }
}

/** A whole zip in memory, for files already here; a folder's `data` is empty. */
export function zipBlob(files: { path: string; data: Uint8Array; folder?: boolean }[]): Blob {
  const zip = new ZipWriter(files.map((f) => ({ path: f.path, size: f.data.length, folder: f.folder })));
  const parts: Uint8Array<ArrayBuffer>[] = [];
  files.forEach((f, i) => {
    parts.push(zip.header(i) as Uint8Array<ArrayBuffer>, zip.data(i, f.data) as Uint8Array<ArrayBuffer>, zip.footer(i) as Uint8Array<ArrayBuffer>);
  });
  parts.push(zip.end() as Uint8Array<ArrayBuffer>);
  return new Blob(parts, { type: "application/zip" });
}

/**
 * Cuts files that arrive back to back (`sizes`, in order) into the zip's
 * entries as their bytes go by; `end()` once all arrived.
 */
export function zipInto(zip: ZipWriter, sizes: number[], out: (bytes: Uint8Array) => Promise<void>) {
  let file = -1;
  let left = 0;
  /** On to the next file while this one is complete (empty ones too). */
  const advance = async (last: boolean) => {
    while (left === 0 && file < sizes.length - 1) {
      if (file >= 0) await out(zip.footer(file));
      file++;
      left = sizes[file];
      await out(zip.header(file));
      if (left > 0 && !last) return;
    }
  };
  return {
    async write(bytes: Uint8Array) {
      while (bytes.length > 0) {
        await advance(false);
        if (left === 0) throw new Error("more bytes than the files hold");
        const take = Math.min(left, bytes.length);
        await out(zip.data(file, bytes.subarray(0, take)));
        left -= take;
        bytes = bytes.subarray(take);
      }
    },
    async end() {
      await advance(true);
      if (file >= 0) await out(zip.footer(file));
      await out(zip.end());
    },
  };
}
