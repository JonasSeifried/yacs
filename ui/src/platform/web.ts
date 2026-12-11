// The PWA's backend: crypto in WASM (`yacs-wasm`, the same Rust code the
// desktop runs), network via fetch to the relay that served the page.
// Spaces are kept in localStorage; the page's CSP allows no third-party
// scripts that could read them.

import init, { CodeInviter, CodeJoiner, Pairing, dropSpace, inviteSlot, newDrop, newStream, openInvite, qrSvg } from "../wasm/yacs";
import type { DownloadMessage, DownloadMode, DownloadRequest } from "../mobile/download.worker";
import { OPFS_DIR } from "../mobile/download.worker";
import { dropUrl, guessDeviceName, isIos } from "../mobile/link";
import type { UploadMessage, UploadRequest } from "../mobile/upload.worker";
import { cutText, htmlFitsPreview } from "../shared/clip";
import { LINKS_UNAVAILABLE, NO_DROPS_ON_PLAN, PREMIUM_KEY_IS_NO_ACCOUNT_KEY, PREMIUM_KEY_PREFIX } from "../shared/plan";
import { zipEntries } from "../shared/files";
import { SseParser } from "../shared/sse";
import { chunkSizeFor } from "../shared/stream";
import { type ZipEntry, zipSize } from "../shared/zip";
import type {
  ChannelEvent,
  Clip,
  ClipItem,
  ClipMeta,
  ClipView,
  CreateDrop,
  DropCreated,
  DropInfo,
  DropPreview,
  DropStatus,
  LinkView,
  PremiumView,
  ServerConfig,
  SpaceLimits,
  StreamInfo,
} from "../shared/types";
import { API, CODE_ATTEMPTS, readBody, readSlot, reason, relayRequest, relayUpload, retrying, sentence } from "./relay";
import {
  DEFAULT_SPACE_NAME,
  type Session,
  type Stored,
  type StoredSpace,
  addSpace,
  cleanName,
  loadStored,
  replaceSpace,
  session,
} from "./stored";


/** The relay sends a keep-alive every 20 s; this much silence means the connection is dead. */
const LIVE_IDLE_MS = 60_000;

/** The relay predates live updates (0.2.0). */
export class LiveUnsupported extends Error {}

/** The relay predates typed codes. */
export class CodesUnsupported extends Error {}

/** A decrypted clip: `view` for display, `clip` with every format for copying. */
export interface Decrypted {
  view: ClipView;
  clip: Clip;
}

export type OnProgress = (done: number, total: number) => void;

/** A link made with "Send as link". */
export interface SharedLink {
  url: string;
  expiresAtMs: number;
  /** After the relay's clamping to the plan. */
  downloads: number;
}

let wasm: Promise<unknown> | null = null;
const ready = () => (wasm ??= init());

/**
 * Join the space in an invite link (or start one: `secret` null), once the
 * relay accepts it. It's added after the other spaces and shown; nothing is
 * stored if the relay says no.
 */
export async function enterSpace(secret: string | null, name: string, token: string | null, deviceName: string): Promise<Stored> {
  await ready();
  const alone = secret === null;
  if (secret === null) {
    const pairing = Pairing.generate();
    secret = pairing.secret();
    pairing.free();
  } else {
    Pairing.fromSecret(secret).free(); // throws if the link is damaged
  }
  const space: StoredSpace = { name: cleanName(name) || DEFAULT_SPACE_NAME, secret };
  if (alone) space.alone = true;
  if (token?.trim().startsWith(PREMIUM_KEY_PREFIX)) throw new Error(PREMIUM_KEY_IS_NO_ACCOUNT_KEY);
  const stored = loadStored();
  const checking = { secret, token: token?.trim() || stored?.token || null, deviceName };
  await new WebClient(checking).check();
  return addSpace(loadStored(), space, token, deviceName);
}

/**
 * A new key and channel for the shown space, on this relay with the stored
 * account key, in its place and under its name; the old channel's clips are
 * deleted, as far as the relay lets this device. Everyone has to be invited
 * again: it's how someone is taken out of a space.
 */
export async function resetSpace(stored: Stored): Promise<Stored> {
  await ready();
  const old = session(stored);
  if (!old) throw new Error("This device isn't in a space.");
  const pairing = Pairing.generate();
  const secret = pairing.secret();
  pairing.free();
  await new WebClient({ ...old, secret }).check();
  // Premium goes with the space; without it, the key's holder moves it.
  await new WebClient(old).carryPremium(secret).catch(() => {});
  const next = replaceSpace(stored, { name: "", secret, alone: true });
  new WebClient(old).clear().catch(() => {});
  return next;
}

/** `GET /api/v1/premium` and the routes that change it (`yacs_core::api::PremiumStatus`). */
interface PremiumStatus {
  id: string;
  spaces: number;
  until_ms?: number;
  ended: boolean;
  attached: string[];
}

/** A premium key's request: the relay's reason, in its words, if it refuses. */
async function premiumRequest(path: string, key: string, method = "GET"): Promise<PremiumStatus> {
  let res: Response;
  try {
    res = await fetch(`${API}/${path}`, { method, headers: { authorization: `Bearer ${key.trim()}` }, cache: "no-store" });
  } catch {
    throw new Error("Can't reach the relay. Check your connection.");
  }
  if (res.ok) return res.json();
  const why = reason(await res.text());
  if (why) throw new Error(sentence(why));
  if (res.status === 404 || res.status === 405) throw new Error("This relay doesn't take premium keys.");
  throw new Error(`Relay error ${res.status}.`);
}

/** `status` with this browser's names for the spaces it's in; `this`: the space shown. */
async function premiumView(stored: Stored, status: PremiumStatus): Promise<PremiumView> {
  await ready();
  const shown = session(stored)?.secret;
  const here = stored.spaces.map((s) => {
    const pairing = Pairing.fromSecret(s.secret);
    const id = pairing.spaceId;
    pairing.free();
    return { id, name: s.name, this: s.secret === shown };
  });
  return {
    id: status.id,
    spaces: status.spaces,
    untilMs: status.until_ms ?? null,
    ended: status.ended,
    attached: status.attached.map((id) => {
      const known = here.find((s) => s.id === id);
      return { id, name: known?.name ?? null, this: known?.this ?? false };
    }),
  };
}

/** The shown space's channel id and space id. */
async function shownSpace(stored: Stored): Promise<{ channel: string; id: string }> {
  await ready();
  const shown = session(stored);
  if (!shown) throw new Error("This device isn't in a space.");
  const pairing = Pairing.fromSecret(shown.secret);
  const found = { channel: pairing.channelId, id: pairing.spaceId };
  pairing.free();
  return found;
}

/** What a premium key upgrades. The key is never stored. */
export async function premiumStatus(stored: Stored, key: string): Promise<PremiumView> {
  return premiumView(stored, await premiumRequest("premium", key));
}

/** Upgrades the shown space, moving premium from the key's space with the space id `from` if given. */
export async function upgradeSpace(stored: Stored, key: string, from: string | null): Promise<PremiumView> {
  const { channel } = await shownSpace(stored);
  const query = from ? `?from=${encodeURIComponent(from)}` : "";
  return premiumView(stored, await premiumRequest(`premium/spaces/${channel}${query}`, key, "PUT"));
}

/** Takes premium from the shown space (or the key's space with the space id `target`). */
export async function downgradeSpace(stored: Stored, key: string, target: string | null): Promise<PremiumView> {
  const id = target ?? (await shownSpace(stored)).id;
  return premiumView(stored, await premiumRequest(`premium/spaces/${encodeURIComponent(id)}`, key, "DELETE"));
}

/** `text` (an invite link) as a QR code, a `data:` URL for an `<img>`. */
export async function qrCode(text: string): Promise<string> {
  await ready();
  return `data:image/svg+xml,${encodeURIComponent(qrSvg(text))}`;
}

/** This relay's settings, before this device is in a space. */
export async function relayConfig(): Promise<ServerConfig> {
  return (await relayRequest(`${API}/config`, null)).json();
}

/** What a one-time invite holds. */
export interface TakenInvite {
  /** The space's secret. */
  space: string;
  name: string;
  inviter: string;
  token: string | null;
}

/** Takes the invite from the relay, which hands it out once. */
export async function takeInvite(secret: string): Promise<TakenInvite> {
  await ready();
  const res = await relayRequest(`${API}/invites/${inviteSlot(secret)}`, null, {}, [404]);
  if (res.status === 404) {
    throw new Error("This invite was already used or has expired. Make a new one on the other device (Settings → Invite a device).");
  }
  return openInvite(secret, new Uint8Array(await res.arrayBuffer())) as TakenInvite;
}

/**
 * Types `code` (shown by a device in the space) into the relay's rendezvous
 * and returns the invite. Waits while the other device answers.
 */
export async function joinWithCode(code: string, deviceName: string): Promise<TakenInvite> {
  await ready();
  const joiner = new CodeJoiner(code.trim());
  try {
    const base = `${API}/rendezvous/${joiner.nameplate}`;
    // Reads are retried (see `readSlot`); the answer isn't: one whose
    // response got lost would be refused the second time, as if someone else
    // had used the code.
    const message = await readSlot(`${base}/a/0`, false);
    if (!message) throw new Error("No code like that is open. Check the number, or show a new code on the other device.");
    const answer = joiner.answer(message, deviceName) as Uint8Array<ArrayBuffer>;
    const put = await relayRequest(`${base}/b/0`, null, { method: "PUT", body: answer }, [404, 409]);
    if (put.status === 409) throw new Error("Someone else already used this code. Show a new one on the other device.");
    if (put.status === 404) throw new Error("That code expired. Show a new one on the other device.");
    const sealed = await readSlot(`${base}/a/1`, true);
    try {
      if (sealed) return joiner.openInvite(sealed) as TakenInvite;
    } catch {
      // Falls through: the code was wrong.
    }
    throw new Error("That code didn't work. Check it and try again with the new code the other device shows.");
  } finally {
    joiner.free();
  }
}

/**
 * Reads what a share link (`#drop=v1.…`) holds, read-only and without a
 * space: `list` and `dropStatus` are free, `get` and downloads count against
 * the link's downloads. Nothing about it is stored.
 */
export async function openDrop(secret: string): Promise<WebClient> {
  await ready();
  return new WebClient({ secret: dropSpace(secret), token: null, deviceName: "" }, "drops");
}

/** What `items` and `bigFiles` are, for a link's preview (see `yacs_core::DropPreview::of`). */
export function previewOf(items: ClipItem[], bigFiles: File[], from: string | null): DropPreview {
  const files: { size: number; mime: string }[] = [
    ...items.flatMap((i) => ("File" in i ? [{ size: i.File.data.length, mime: i.File.mime }] : [])),
    ...bigFiles.map((f) => ({ size: f.size, mime: f.type })),
  ];
  const preview: DropPreview = { kind: "other", bytes: 0, chars: 0, files: 0, from: from?.trim() || null };
  if (files.length) {
    const images = files.filter((f) => f.mime.startsWith("image/")).length;
    return {
      ...preview,
      kind: files.length === 1 && images === 1 ? "image" : "files",
      files: files.length,
      bytes: files.reduce((sum, f) => sum + f.size, 0),
    };
  }
  for (const item of items) {
    if ("Image" in item) return { ...preview, kind: "image", bytes: item.Image.data.length };
  }
  for (const item of items) {
    if ("Text" in item) {
      return { ...preview, kind: "text", bytes: new TextEncoder().encode(item.Text).length, chars: [...item.Text].length };
    }
  }
  return preview;
}

/** Where a client's clips are: a space's, or a share link's read-only ones. */
export type ClipsBase = "channels" | "drops";

export class WebClient {
  private pairing: Promise<Pairing>;
  private cache = new Map<string, Decrypted>();

  constructor(
    private stored: Session,
    private base: ClipsBase = "channels",
  ) {
    this.pairing = ready().then(() => Pairing.fromSecret(stored.secret));
  }

  /** The space's (or link's) channel id. */
  async channelId(): Promise<string> {
    return (await this.pairing).channelId;
  }

  async config(): Promise<ServerConfig> {
    return (await this.request(`${API}/config`)).json();
  }

  /** What this space may do; null from relays before 0.5.0. */
  async limits(): Promise<SpaceLimits | null> {
    const url = `${API}/channels/${(await this.pairing).channelId}/limits`;
    const res = await this.request(url, {}, [404]);
    return res.status === 404 ? null : res.json();
  }

  /** Proves the relay lets this device into the space, registering a new one (which may take the account key). */
  async check(): Promise<void> {
    if ((await this.config()).accounts) await this.limits();
  }

  /** Newest first. Also forgets cached clips that are gone. */
  async list(): Promise<ClipMeta[]> {
    const listed: ClipMeta[] = await (await this.request(await this.clipsUrl())).json();
    const ids = new Set(listed.map((m) => m.id));
    for (const id of this.cache.keys()) if (!ids.has(id)) this.cache.delete(id);
    return listed;
  }

  /**
   * Parks a one-time invite to this space on the relay, for a day: its
   * secret for the link, and the slot `invite_used` events name.
   */
  async invite(spaceName: string): Promise<{ secret: string; slot: string }> {
    const pairing = await this.pairing;
    const made = pairing.invite(spaceName, this.stored.deviceName, await this.inviteToken()) as {
      secret: string;
      slot: string;
      sealed: Uint8Array<ArrayBuffer>;
    };
    const url = `${API}/channels/${pairing.channelId}/invites/${made.slot}`;
    await this.request(url, { method: "PUT", body: made.sealed });
    return { secret: made.secret, slot: made.slot };
  }

  /** Takes back an invite nobody used. Best effort: it expires anyway. */
  async revokeInvite(slot: string): Promise<void> {
    const url = `${API}/channels/${(await this.pairing).channelId}/invites/${slot}`;
    await this.request(url, { method: "DELETE" }, [404]).catch(() => {});
  }

  /**
   * Shows codes (`7-tulip-apple`) for another device to type, a new one
   * after a wrong guess (`replaced`) or when one expires, until a device
   * joins with one; resolves to its name. Stop with `signal`. Throws
   * `CodesUnsupported` on relays without them.
   */
  async showCodes(spaceName: string, onCode: (code: string, replaced: boolean) => void, signal: AbortSignal): Promise<string> {
    const pairing = await this.pairing;
    const base = `${API}/channels/${pairing.channelId}/rendezvous`;
    const token = await this.inviteToken();
    let replaced = false;
    for (;;) {
      const inviter = new CodeInviter();
      let nameplate: number | null = null;
      try {
        const opened = await this.request(base, { method: "POST", body: inviter.message as Uint8Array<ArrayBuffer>, signal }, [404, 405]);
        if (!opened.ok) throw new CodesUnsupported("This relay can't show codes.");
        nameplate = ((await opened.json()) as { nameplate: number }).nameplate;
        onCode(inviter.code(nameplate), replaced);
        const answer = await this.waitFor(`${base}/${nameplate}/b/0`, signal);
        if (!answer) {
          replaced = false; // expired: nobody typed it
          continue;
        }
        let device: string;
        try {
          device = inviter.finish(nameplate, answer);
        } catch {
          replaced = true; // a wrong code uses this one up
          continue;
        }
        const sealed = inviter.sealInvite(pairing, spaceName, this.stored.deviceName, token) as Uint8Array<ArrayBuffer>;
        const put = await this.request(`${base}/${nameplate}/a/1`, { method: "PUT", body: sealed, signal }, [404]);
        if (put.status === 404) {
          replaced = false;
          continue;
        }
        nameplate = null; // the joiner reading a/1 closes it
        return device;
      } finally {
        inviter.free();
        if (nameplate !== null) this.request(`${base}/${nameplate}`, { method: "DELETE" }, [404]).catch(() => {});
      }
    }
  }

  /**
   * A message the other side of a rendezvous leaves, or null once it's gone.
   * Retried on network trouble, like the joiner's reads (see `joinWithCode`).
   */
  private async waitFor(url: string, signal: AbortSignal): Promise<Uint8Array | null> {
    for (;;) {
      const res = await retrying(() => this.request(`${url}?wait=25`, { signal }, [204, 404]), signal, CODE_ATTEMPTS);
      if (res.status === 404) return null;
      if (res.status === 200) return new Uint8Array(await res.arrayBuffer());
    }
  }

  /** The account key goes into invites only for relays before 0.5.0, whose spaces all needed it. */
  private async inviteToken(): Promise<string | null> {
    return this.stored.token && !(await this.config()).accounts ? this.stored.token : null;
  }

  /**
   * Fetched once and decrypted: clips never change. Null if it's gone.
   * `onProgress` hears how much of the clip arrived (files of up to a few MB
   * travel in the clip itself).
   */
  async get(id: string, onProgress?: OnProgress): Promise<Decrypted | null> {
    const cached = this.cache.get(id);
    if (cached) return cached;
    const res = await this.request(`${await this.clipsUrl()}/${encodeURIComponent(id)}`, {}, [404]);
    if (res.status === 404) return null;
    const envelope = await readBody(res, onProgress);
    const meta: ClipMeta = {
      id: res.headers.get("x-yacs-clip-id") ?? id,
      created_at_ms: Number(res.headers.get("x-yacs-created-at")),
      expires_at_ms: Number(res.headers.get("x-yacs-expires-at")),
      // Chunks included; relays before 0.3.0 don't say.
      size: Number(res.headers.get("x-yacs-size") ?? envelope.length),
      chunked: res.headers.get("x-yacs-chunked") === "1",
    };
    let clip: Clip;
    try {
      clip = (await this.pairing).open(envelope) as Clip;
    } catch (e) {
      // A kind of clip this build doesn't know yet.
      if (String(e).includes("malformed")) throw new Error("This clip needs a newer YACS. Close and reopen the app to update it.");
      throw e;
    }
    return this.remember(meta, clip);
  }

  /**
   * `items` with `files` too big for the clip: the files upload in a worker,
   * as chunks, and the clip is listed once they're all in.
   */
  async sendBig(
    items: ClipItem[],
    files: File[],
    ttlSecs: number,
    config: ServerConfig,
    onProgress: OnProgress,
    signal: AbortSignal,
  ): Promise<Decrypted> {
    if (!config.chunked) throw new Error("This relay only takes smaller files. Update it to send big ones.");
    await ready();
    const described = files.map((f) => ({ name: f.name || "file", mime: f.type || "application/octet-stream", size: f.size }));
    const stream = newStream(described, chunkSizeFor(config.chunked)) as StreamInfo;
    const clip: Clip = {
      created_at_ms: Date.now(),
      device_name: this.stored.deviceName,
      items: [...items, { Stream: stream }],
    };
    const request: UploadRequest = { type: "start", secret: this.stored.secret, token: this.stored.token, clip, files, ttlSecs };
    const worker = new Worker(new URL("../mobile/upload.worker.ts", import.meta.url), { type: "module" });
    try {
      const meta = await new Promise<ClipMeta>((resolve, reject) => {
        signal.addEventListener("abort", () => worker.postMessage({ type: "cancel" }), { once: true });
        worker.onerror = () => reject(new Error("The upload stopped unexpectedly."));
        worker.onmessage = ({ data }: MessageEvent<UploadMessage>) => {
          if (data.type === "progress") onProgress(data.done, data.total);
          else if (data.type === "done") resolve(data.meta);
          else reject(new Error(data.message));
        };
        worker.postMessage(request);
      });
      return this.remember(meta, clip);
    } finally {
      worker.terminate();
    }
  }

  /**
   * One file of a chunked clip, decrypted in a worker. Resolves to the file
   * for the page to share or save (iOS, and browsers without the service
   * worker), or to null when the browser is saving it already.
   */
  download(id: string, stream: StreamInfo, file: number, onProgress: OnProgress, signal: AbortSignal): Promise<File | null> {
    const { name, size, mime } = stream.files[file];
    return this.fetchStream(id, stream, { file, name, size, mime }, onProgress, signal);
  }

  /**
   * All of a chunked clip's files as one zip named `name`, with the copied
   * folders' `emptyFolders`, for folders. Resolves like `download`.
   */
  downloadZip(id: string, stream: StreamInfo, emptyFolders: string[], name: string, onProgress: OnProgress, signal: AbortSignal): Promise<File | null> {
    const zip = zipEntries(stream.files, emptyFolders);
    return this.fetchStream(id, stream, { file: 0, zip, name, size: zipSize(zip), mime: "application/zip" }, onProgress, signal);
  }

  private async fetchStream(
    id: string,
    stream: StreamInfo,
    target: { file: number; zip?: ZipEntry[]; name: string; size: number; mime: string },
    onProgress: OnProgress,
    signal: AbortSignal,
  ): Promise<File | null> {
    const { name, size, mime } = target;
    const mode = downloadMode();
    const request: DownloadRequest = {
      type: "start",
      secret: this.stored.secret,
      token: this.stored.token,
      base: this.base,
      clipId: id,
      stream,
      file: target.file,
      zip: target.zip,
      mode,
    };
    const transfer: Transferable[] = [];
    let saving: (() => void) | undefined;
    if (mode === "port") {
      const started = await streamThroughServiceWorker(name, size);
      if (started) {
        request.port = started.port;
        transfer.push(started.port);
        saving = started.save;
      } else {
        request.mode = hasOpfs() ? "opfs" : "memory";
      }
    }

    const worker = new Worker(new URL("../mobile/download.worker.ts", import.meta.url), { type: "module" });
    // A service worker streaming a response may be stopped when it looks idle.
    const keepAlive = setInterval(() => navigator.serviceWorker?.controller?.postMessage({ type: "keepalive" }), 20_000);
    try {
      const done = await new Promise<DownloadMessage & { type: "done" }>((resolve, reject) => {
        signal.addEventListener("abort", () => worker.postMessage({ type: "cancel" }), { once: true });
        worker.onerror = () => reject(new Error("The download stopped unexpectedly."));
        worker.onmessage = ({ data }: MessageEvent<DownloadMessage>) => {
          if (data.type === "progress") onProgress(data.done, data.total);
          else if (data.type === "done") resolve(data);
          else reject(new Error(data.message));
        };
        worker.postMessage(request, transfer);
        saving?.();
      });
      if (done.name) {
        const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle(OPFS_DIR);
        const stored = await (await dir.getFileHandle(done.name)).getFile();
        return new File([stored], name, { type: mime });
      }
      if (done.blob) return new File([done.blob], name, { type: mime });
      return null;
    } finally {
      clearInterval(keepAlive);
      worker.terminate();
    }
  }

  /** In one request; `onProgress` hears how much of it went out. */
  async send(items: ClipItem[], ttlSecs: number, onProgress?: OnProgress, signal?: AbortSignal): Promise<Decrypted> {
    const clip: Clip = { created_at_ms: Date.now(), device_name: this.stored.deviceName, items };
    const envelope = (await this.pairing).seal(clip) as Uint8Array<ArrayBuffer>;
    const url = `${await this.clipsUrl()}?ttl=${Math.max(1, Math.round(ttlSecs))}`;
    if (onProgress) {
      const body = await relayUpload(url, this.stored.token, envelope, onProgress, signal ?? new AbortController().signal);
      return this.remember(JSON.parse(body), clip);
    }
    const res = await this.request(url, {
      method: "POST",
      headers: { "content-type": "application/octet-stream" },
      body: envelope,
    });
    return this.remember(await res.json(), clip);
  }

  /**
   * "Send as link": `items` (and `bigFiles`, as chunks) in a new link of
   * this space that `downloads` people may download within `ttlSecs`, both
   * clamped to the space's plan. The space's devices can see it with its
   * `label` (the sealed note); the clip itself carries no device name. If
   * sending fails, the link is taken back.
   */
  async share(
    items: ClipItem[],
    bigFiles: File[],
    terms: { downloads: number; ttlSecs: number; label: string },
    config: ServerConfig | null,
    onProgress: OnProgress,
    signal: AbortSignal,
  ): Promise<SharedLink> {
    const pairing = await this.pairing;
    const made = newDrop() as { secret: string; space: string; channelId: string };
    const url = dropUrl(made.secret);
    const linkPairing = Pairing.fromSecret(made.space);
    const what = previewOf(items, bigFiles, senderName(this.stored.deviceName));
    let preview: string;
    try {
      preview = linkPairing.sealDropPreview(what);
    } finally {
      linkPairing.free();
    }
    const body: CreateDrop = {
      kind: "one_way",
      channel: made.channelId,
      downloads: terms.downloads,
      ttl_secs: Math.max(1, Math.round(terms.ttlSecs)),
      note: pairing.sealDropNote(made.channelId, url, terms.label, what.kind === "other" ? undefined : what.bytes),
      preview,
    };
    const drops = `${API}/channels/${pairing.channelId}/drops`;
    const res = await this.request(drops, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) }, [
      403, 404, 405,
    ]);
    if (res.status === 403) {
      // The plan makes no links, or the relay says why not.
      const error: unknown = await res.json().then((b) => b?.error, () => null);
      if (typeof error !== "string") throw new Error("The relay refused to create the link.");
      throw new Error(error === NO_DROPS_ON_PLAN ? LINKS_UNAVAILABLE : sentence(error));
    }
    if (!res.ok) throw new Error("This relay is too old for links. Update it to 0.9 or later.");
    const created: DropCreated = await res.json();
    // Only the sender may send its clip: with the token the relay just gave.
    const link = new WebClient({ secret: made.space, token: created.write_token, deviceName: "" });
    // The relay keeps the clip as long as the link, whatever's asked for.
    const ttl = Math.max(1, (created.expires_at_ms - Date.now()) / 1000);
    try {
      if (bigFiles.length) {
        if (!config) throw new Error("Still talking to the relay. Try again in a moment.");
        await link.sendBig(items, bigFiles, ttl, config, onProgress, signal);
      } else {
        await link.send(items, ttl, onProgress, signal);
      }
    } catch (e) {
      this.request(`${drops}/${made.channelId}`, { method: "DELETE" }, [404]).catch(() => {});
      throw e;
    }
    return { url, expiresAtMs: created.expires_at_ms, downloads: created.downloads };
  }

  /**
   * The space's links, and those opened today, newest first, with what
   * their notes say (the same as the desktop's `list_links`).
   */
  async listLinks(): Promise<LinkView[]> {
    const pairing = await this.pairing;
    const listed: DropInfo[] = await (await this.request(`${API}/channels/${pairing.channelId}/drops`)).json();
    return listed.map((drop) => {
      let note: { link: string; label: string; size?: number | null } | null = null;
      try {
        if (drop.note) note = pairing.openDropNote(drop.channel, drop.note) as { link: string; label: string; size?: number | null };
      } catch {
        // Made by a device whose note this one can't read.
      }
      return {
        channel: drop.channel,
        createdAtMs: drop.created_at_ms,
        expiresAtMs: drop.expires_at_ms,
        uploaded: drop.size !== undefined && drop.size !== null,
        size: note?.size ?? null,
        downloads: drop.downloads,
        downloaded: drop.downloaded,
        url: note?.link ?? null,
        label: note?.label ?? null,
        usedUpAtMs: drop.used_up_at_ms ?? null,
      };
    });
  }

  /** Stops one of the space's links: nobody who hasn't opened it yet can. */
  async stopLink(channel: string): Promise<void> {
    const url = `${API}/channels/${(await this.pairing).channelId}/drops/${encodeURIComponent(channel)}`;
    await this.request(url, { method: "DELETE" }, [404]);
  }

  /**
   * For a share link's reader: what it holds, before anything downloads
   * (free), with its preview if the sender left one that opens.
   */
  async dropStatus(): Promise<{ status: DropStatus; preview: DropPreview | null }> {
    const pairing = await this.pairing;
    const status: DropStatus = await (await this.request(`${API}/drops/${pairing.channelId}`)).json();
    let preview: DropPreview | null = null;
    try {
      if (status.preview) preview = pairing.openDropPreview(status.preview) as DropPreview;
    } catch {
      // From a newer YACS, or damaged: the page says less.
    }
    return { status, preview };
  }

  /** Deletes every clip of the space, for every device. */
  /**
   * After a reset: the space with `secret` (its new channel) takes this
   * one's premium, if it has any. Relays without premium answer 404.
   */
  async carryPremium(secret: string): Promise<void> {
    await ready();
    const to = Pairing.fromSecret(secret);
    const channel = to.channelId;
    to.free();
    const url = `${API}/channels/${await this.channelId()}/premium/carry`;
    const init = { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ channel }) };
    await this.request(url, init, [404]);
  }

  async clear(): Promise<void> {
    await this.request(await this.clipsUrl(), { method: "DELETE" });
    this.cache.clear();
  }

  async delete(id: string): Promise<void> {
    await this.request(`${await this.clipsUrl()}/${encodeURIComponent(id)}`, { method: "DELETE", keepalive: true }, [404]);
    this.cache.delete(id);
  }

  /**
   * Streams live changes until `signal` aborts or the connection drops.
   * `onOpen` runs once connected: re-list then, since nothing is missed from
   * that point on. Throws `LiveUnsupported` for relays before 0.2.0.
   */
  async listen(signal: AbortSignal, onOpen: () => void, onEvent: (event: ChannelEvent) => void): Promise<void> {
    const url = `${API}/channels/${(await this.pairing).channelId}/events`;
    const res = await this.request(url, { signal, headers: { accept: "text/event-stream" } }, [404]);
    if (res.status === 404) throw new LiveUnsupported("The relay has no live updates.");
    if (!res.body) throw new Error("The relay sent no event stream.");
    onOpen();
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    const parser = new SseParser();
    try {
      for (;;) {
        const { done, value } = await within(reader.read(), LIVE_IDLE_MS);
        if (done) return;
        for (const data of parser.feed(decoder.decode(value, { stream: true }))) {
          let event: ChannelEvent = { type: "other" };
          try {
            event = JSON.parse(data);
          } catch {
            // Unknown or broken: still a sign that something changed.
          }
          onEvent(event);
        }
      }
    } finally {
      reader.cancel().catch(() => {});
    }
  }

  private remember(meta: ClipMeta, clip: Clip): Decrypted {
    const decrypted = { view: clipView(meta, clip), clip };
    this.cache.set(meta.id, decrypted);
    return decrypted;
  }

  private async clipsUrl() {
    return `${API}/${this.base}/${(await this.pairing).channelId}/clips`;
  }

  private request(url: string, init: RequestInit = {}, okStatuses: number[] = []): Promise<Response> {
    return relayRequest(url, this.stored.token, init, okStatuses);
  }
}

/**
 * The service worker streams downloads straight into the browser's
 * downloads, except on iOS, where that's unreliable (and in a home screen
 * app, unknown); there the file goes through OPFS and the share sheet.
 */
function downloadMode(): DownloadMode {
  if (!isIos() && navigator.serviceWorker?.controller) return "port";
  return hasOpfs() ? "opfs" : "memory";
}

function hasOpfs(): boolean {
  return typeof navigator.storage?.getDirectory === "function";
}

/**
 * Registers a download with the service worker. Returns the port the
 * download worker feeds and `save`, which starts the browser's download; or
 * null if the service worker doesn't answer (an older one is still active).
 */
async function streamThroughServiceWorker(name: string, size: number): Promise<{ port: MessagePort; save: () => void } | null> {
  const sw = navigator.serviceWorker?.controller;
  if (!sw) return null;
  const data = new MessageChannel();
  const ack = new MessageChannel();
  const token = crypto.randomUUID();
  const ready = new Promise<boolean>((resolve) => {
    ack.port1.onmessage = () => resolve(true);
    setTimeout(() => resolve(false), 3000);
  });
  sw.postMessage({ type: "download", token, name, size }, [data.port1, ack.port2]);
  if (!(await ready)) return null;
  const save = () => {
    const frame = Object.assign(document.createElement("iframe"), { hidden: true, src: `/download/${token}` });
    document.body.append(frame);
    // Long enough for the browser to take over the download.
    setTimeout(() => frame.remove(), 60_000);
  };
  return { port: data.port2, save };
}

/**
 * Removes downloaded files from OPFS once they're shared: those of one clip,
 * or all of them (left over when the app was closed before sharing).
 */
export async function forgetDownloads(clipId?: string) {
  try {
    const root = await navigator.storage.getDirectory();
    if (clipId === undefined) return await root.removeEntry(OPFS_DIR, { recursive: true });
    const dir = await root.getDirectoryHandle(OPFS_DIR);
    for await (const name of (dir as unknown as { keys(): AsyncIterable<string> }).keys()) {
      if (name.startsWith(`${clipId}-`)) await dir.removeEntry(name);
    }
  } catch {
    // none, or no OPFS
  }
}

/** The device's name as a link's sender, unless it's just the name the app guessed. */
function senderName(deviceName: string): string | null {
  const name = deviceName.trim();
  return name && name !== guessDeviceName() && name !== "Phone" ? name : null;
}


function within<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error("The live update connection went quiet.")), ms);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

/** The same shape the desktop's Rust `ClipView` has, so both UIs share helpers. */
export function clipView(meta: ClipMeta, clip: Clip): ClipView {
  const view: ClipView = {
    meta,
    deviceName: clip.device_name,
    text: null,
    textTruncated: false,
    html: null,
    hasHtml: false,
    rtf: false,
    image: null,
    files: [],
    emptyFolders: clip.empty_folders ?? [],
  };
  for (const item of clip.items) {
    // Capped like the desktop's previews; copying takes the whole clip.
    if ("Text" in item) {
      if (view.text === null) {
        const preview = cutText(item.Text);
        view.text = preview.text;
        view.textTruncated = preview.cut;
      }
    } else if ("Html" in item) {
      view.hasHtml = true;
      if (view.html === null && htmlFitsPreview(item.Html)) view.html = item.Html;
    } else if ("Rtf" in item) view.rtf = true;
    else if ("Image" in item) view.image ??= { mime: item.Image.mime, size: item.Image.data.length, width: null, height: null };
    else if ("File" in item) view.files.push({ name: item.File.name, mime: item.File.mime, size: item.File.data.length });
    else view.files.push(...item.Stream.files);
  }
  return view;
}
