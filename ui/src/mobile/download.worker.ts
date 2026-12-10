// Downloads one file of a chunked clip, off the page's thread: chunks are
// fetched a few ahead, each starting once the one before is halfway in (so
// the first arrives early on a slow connection instead of sharing it with
// the others), counted as their bytes arrive, opened in WASM and handed on
// in order to
// - "port": the service worker, which streams them to the browser's downloads
//   (a pull at a time, so nothing piles up in memory),
// - "opfs": a file in the origin private file system (iOS: the page shares it
//   from there, since a multi-GB Blob would get the tab killed),
// - "memory": a Blob, when neither is available.
// With `zip`, it's all the clip's files in one zip instead (folders).

import init, { Pairing } from "../wasm/yacs";
import { API, RelayError, errorText, relayRequest, retrying } from "../platform/relay";
import { ChunkTally, throttled } from "../shared/progress";
import { chunkCount, chunkLen, fileChunks, fileSlice, sealedChunkLen, streamTotal } from "../shared/stream";
import type { StreamInfo } from "../shared/types";
import { type ZipEntry, ZipWriter, zipInto } from "../shared/zip";

export type DownloadMode = "port" | "opfs" | "memory";

export interface DownloadRequest {
  type: "start";
  secret: string;
  token: string | null;
  /** "drops": a share link's clip, by the relay's read-only routes. */
  base?: "channels" | "drops";
  clipId: string;
  stream: StreamInfo;
  file: number;
  /** All files instead of `file`, as one zip with these entries: one per file, then folders. */
  zip?: ZipEntry[];
  mode: DownloadMode;
  /** "port": to the service worker. */
  port?: MessagePort;
}

export type DownloadMessage =
  | { type: "progress"; done: number; total: number }
  /** "port": the browser has it. "opfs": in `OPFS_DIR` under `name`. "memory": `blob`. */
  | { type: "done"; name?: string; blob?: Blob }
  | { type: "error"; message: string };

/** Where downloads wait in the origin private file system until they're shared. */
export const OPFS_DIR = "yacs-downloads";
const AHEAD = 3;

const scope = self as unknown as {
  onmessage: ((e: MessageEvent<DownloadRequest | { type: "cancel" }>) => void) | null;
  postMessage(message: DownloadMessage): void;
};
const controller = new AbortController();

scope.onmessage = (e) => {
  if (e.data.type === "cancel") return controller.abort();
  const req = e.data;
  download(req, controller.signal).then(
    (done) => scope.postMessage(done),
    (err) => {
      const message = controller.signal.aborted ? "Download cancelled." : errorText(err);
      req.port?.postMessage({ type: "error", message });
      scope.postMessage({ type: "error", message });
    },
  );
};

interface Sink {
  write(bytes: Uint8Array): Promise<void>;
  close(): Promise<DownloadMessage>;
}

async function download(req: DownloadRequest, signal: AbortSignal): Promise<DownloadMessage> {
  await init();
  const pairing = Pairing.fromSecret(req.secret);
  const cipher = pairing.streamCipher(req.stream);
  const url = `${API}/${req.base ?? "channels"}/${pairing.channelId}/clips/${encodeURIComponent(req.clipId)}/chunks`;
  pairing.free();

  const { stream, file } = req;
  const zip = req.zip && new ZipWriter(req.zip);
  const sink = await openSink(req, zip ? zip.size : stream.files[file].size, signal);
  const [first, end] = zip ? [0, chunkCount(stream)] : fileChunks(stream, file);
  const total = zip ? streamTotal(stream) : stream.files[file].size;
  /** What chunk `index` carries of what's downloaded. */
  const weight = (index: number) => {
    if (zip) return chunkLen(stream, index);
    const [from, to] = fileSlice(stream, file, index);
    return to - from;
  };
  const tally = new ChunkTally(total);
  const progress = throttled((done) => scope.postMessage({ type: "progress", done, total }));
  /** Chunk `index`, fetched once `after` resolves; `half` resolves once it's halfway in (or failed). */
  const fetchChunk = (index: number, after: Promise<void>) => {
    let halfway = () => {};
    const half = new Promise<void>((resolve) => (halfway = resolve));
    const len = sealedChunkLen(stream, index);
    const received = (bytes: number) => {
      tally.update(index, bytes, len, weight(index));
      progress.update(tally.done);
      if (bytes * 2 >= len) halfway();
    };
    const plain = after
      .then(() =>
        retrying(async () => {
          received(0);
          const res = await relayRequest(`${url}/${index}`, req.token, { signal });
          return readChunk(res, len, received, signal);
        }, signal),
      )
      .then((sealed) => {
        tally.finish(index, weight(index));
        return cipher.open(index, sealed);
      })
      .finally(halfway);
    return { plain, half };
  };

  const ahead: { plain: Promise<Uint8Array>; half: Promise<void> }[] = [];
  let next = first;
  const into = req.zip && zip ? zipInto(zip, req.zip.map((e) => e.size), (bytes) => sink.write(bytes)) : null;
  scope.postMessage({ type: "progress", done: 0, total });
  try {
    for (let index = first; index < end; index++) {
      while (ahead.length < AHEAD && next < end) {
        const chunk = fetchChunk(next++, ahead.at(-1)?.half ?? Promise.resolve());
        chunk.plain.catch(() => {}); // awaited below; don't report it twice
        ahead.push(chunk);
      }
      const plain = await ahead.shift()!.plain;
      if (into) {
        await into.write(plain);
        continue;
      }
      const [from, to] = fileSlice(stream, file, index);
      await sink.write(plain.subarray(from, to));
    }
    progress.flush();
    await into?.end();
    return await sink.close();
  } finally {
    cipher.free();
  }
}

/**
 * The sealed chunk in `res`, `len` bytes into a buffer of exactly that size
 * (growing ones bloat memory), reporting the bytes in so far.
 */
async function readChunk(res: Response, len: number, received: (bytes: number) => void, signal: AbortSignal): Promise<Uint8Array> {
  if (!res.body) {
    const sealed = new Uint8Array(await res.arrayBuffer());
    received(sealed.length);
    return sealed;
  }
  const sealed = new Uint8Array(len);
  const reader = res.body.getReader();
  let got = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (got + value.length > len) throw new RelayError("The relay sent a chunk of the wrong size.", false);
      sealed.set(value, got);
      got += value.length;
      received(got);
    }
  } catch (e) {
    // Don't let the rest of it keep coming while a retry starts.
    reader.cancel().catch(() => {});
    if (signal.aborted || e instanceof RelayError) throw e;
    // Cut off midway: worth another try, like a failed request.
    throw new RelayError("Can't reach the relay. Check your connection.", true);
  }
  // Ended early: the connection dropped, not the encryption.
  if (got < len) throw new RelayError("Can't reach the relay. Check your connection.", true);
  return sealed;
}

async function openSink(req: DownloadRequest, size: number, signal: AbortSignal): Promise<Sink> {
  if (req.mode === "port" && req.port) return portSink(req.port, signal);
  if (req.mode === "opfs") {
    const sink = await opfsSink(req).catch(() => null);
    if (sink) return sink;
  }
  return memorySink(size, req.zip ? "application/zip" : req.stream.files[req.file].mime);
}

/** One piece per pull from the service worker's stream. */
function portSink(port: MessagePort, signal: AbortSignal): Sink {
  let credits = 0;
  let wake: (() => void) | null = null;
  port.onmessage = ({ data }) => {
    if (data?.type === "pull") credits++;
    // The browser's download was cancelled.
    if (data?.type === "cancel") controller.abort();
    wake?.();
    wake = null;
  };
  const credit = async () => {
    while (credits === 0) {
      if (signal.aborted) throw new Error("Download cancelled.");
      await new Promise<void>((resolve) => (wake = resolve));
    }
    credits--;
  };
  return {
    async write(bytes) {
      if (bytes.length === 0) return;
      await credit();
      const copy = bytes.slice();
      port.postMessage({ type: "data", bytes: copy }, [copy.buffer]);
    },
    async close() {
      port.postMessage({ type: "end" });
      return { type: "done" };
    },
  };
}

interface SyncAccessHandle {
  write(bytes: Uint8Array, options: { at: number }): number;
  truncate(size: number): void;
  flush(): void;
  close(): void;
}

async function opfsSink(req: DownloadRequest): Promise<Sink> {
  const root = await navigator.storage.getDirectory();
  const dir = await root.getDirectoryHandle(OPFS_DIR, { create: true });
  const name = `${req.clipId}-${req.zip ? "zip" : req.file}`;
  const handle = await dir.getFileHandle(name, { create: true });
  const access = await (handle as unknown as { createSyncAccessHandle(): Promise<SyncAccessHandle> }).createSyncAccessHandle();
  access.truncate(0);
  let at = 0;
  return {
    async write(bytes) {
      at += access.write(bytes, { at });
    },
    async close() {
      access.flush();
      access.close();
      return { type: "done", name };
    },
  };
}

/** Beyond this, a Blob in memory would likely get the tab killed. */
const MEMORY_MAX = 1024 * 1024 * 1024;

function memorySink(size: number, mime: string): Sink {
  if (size > MEMORY_MAX) {
    throw new Error("This browser can't save a file this big. Try Chrome, or YACS on a computer.");
  }
  const parts: Uint8Array<ArrayBuffer>[] = [];
  return {
    async write(bytes) {
      parts.push(bytes.slice());
    },
    async close() {
      return { type: "done", blob: new Blob(parts, { type: mime }) };
    },
  };
}
