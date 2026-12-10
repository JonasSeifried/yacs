// Requests to the relay that served the page, shared by the PWA and its
// upload and download workers.

export const API = "/api/v1";

export class RelayError extends Error {
  /** Worth trying again: the network or the relay had a moment. */
  constructor(
    message: string,
    readonly transient: boolean,
    readonly status?: number,
  ) {
    super(message);
  }
}

/** `fetch` with the access token; throws a `RelayError` with a readable message unless it's ok or in `okStatuses`. */
export async function relayRequest(
  url: string,
  token: string | null,
  init: RequestInit = {},
  okStatuses: number[] = [],
): Promise<Response> {
  const headers = new Headers(init.headers);
  if (token) headers.set("authorization", `Bearer ${token}`);
  let res: Response;
  try {
    res = await fetch(url, { ...init, headers, cache: "no-store" });
  } catch (e) {
    if (init.signal?.aborted) throw e;
    throw new RelayError("Can't reach the relay. Check your connection.", true);
  }
  if (res.ok || okStatuses.includes(res.status)) return res;
  throw relayError(res.status, await res.text(), res.statusText, res.headers.has("retry-after"));
}

/**
 * The body of `res`, reporting the bytes in so far against its length, when
 * it has one: a clip of a few MB takes a while on a slow connection.
 */
export async function readBody(res: Response, onProgress?: (done: number, total: number) => void): Promise<Uint8Array> {
  const total = Number(res.headers.get("content-length"));
  if (!onProgress || !res.body || !(total > 0)) return new Uint8Array(await res.arrayBuffer());
  // Sized up front: collecting parts and joining them would hold it twice.
  let body = new Uint8Array(total);
  let got = 0;
  const reader = res.body.getReader();
  onProgress(0, total);
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (got + value.length > body.length) {
      // Longer than it said (a proxy compressed it, say): grow.
      const grown = new Uint8Array(Math.max(body.length * 2, got + value.length));
      grown.set(body.subarray(0, got));
      body = grown;
    }
    body.set(value, got);
    got += value.length;
    onProgress(Math.min(got, total), total);
  }
  return got === body.length ? body : body.subarray(0, got);
}

/** The relay's reason, from its JSON error body; null for anything else (a proxy's page, say). */
export function reason(body: string): string | null {
  try {
    const error = JSON.parse(body).error;
    return typeof error === "string" ? error : null;
  } catch {
    return null;
  }
}

/** `text` as a sentence: capitalized, with a full stop. */
export function sentence(text: string): string {
  const s = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(s) ? s : `${s}.`;
}

function relayError(status: number, body: string, statusText = "", retryAfter = false): RelayError {
  switch (status) {
    case 401:
      return new RelayError("The relay needs its account key to create a space, or didn't take the one given.", false, 401);
    case 410:
      // A share link that's used up, expired or taken back, in the relay's words.
      return new RelayError(sentence(reason(body) ?? "this link is gone"), false, 410);
    case 413:
      return new RelayError(sentence(reason(body) ?? "this clip is too large for the relay"), false, 413);
    case 429: {
      // Only a rate limit passes by waiting; quotas say why they're reached.
      const why = retryAfter ? null : reason(body);
      return why ? new RelayError(sentence(why), false, 429) : new RelayError("The relay is busy. Trying again…", true, 429);
    }
    case 507:
      return new RelayError("The relay's storage is full.", false, 507);
  }
  const message = reason(body) ?? body;
  const transient = status >= 500 || status === 408;
  return new RelayError(`Relay error ${status}: ${message || statusText}`, transient, status);
}

/**
 * POSTs (or PUTs) `body` like `relayRequest`, reporting how much of it went
 * out: `fetch` can't, `XMLHttpRequest` can (in workers too). Resolves to the
 * response text.
 */
export function relayUpload(
  url: string,
  token: string | null,
  body: Uint8Array<ArrayBuffer>,
  onProgress: (sent: number, total: number) => void,
  signal: AbortSignal,
  method: "POST" | "PUT" = "POST",
): Promise<string> {
  return new Promise((resolve, reject) => {
    // The abort event doesn't fire for a signal that's aborted already.
    if (signal.aborted) return reject(new DOMException("Sending cancelled.", "AbortError"));
    const xhr = new XMLHttpRequest();
    xhr.open(method, url);
    xhr.setRequestHeader("content-type", "application/octet-stream");
    if (token) xhr.setRequestHeader("authorization", `Bearer ${token}`);
    xhr.upload.onprogress = (e) => onProgress(e.loaded, e.total || body.length);
    xhr.onload = () =>
      xhr.status >= 200 && xhr.status < 300
        ? resolve(xhr.responseText)
        : reject(relayError(xhr.status, xhr.responseText, xhr.statusText, xhr.getResponseHeader("retry-after") !== null));
    xhr.onerror = () => reject(new RelayError("Can't reach the relay. Check your connection.", true));
    xhr.onabort = () => reject(new DOMException("Sending cancelled.", "AbortError"));
    const abort = () => xhr.abort();
    signal.addEventListener("abort", abort, { once: true });
    xhr.onloadend = () => signal.removeEventListener("abort", abort);
    xhr.send(body);
  });
}

/** Attempts per chunk. With the backoff below, about four minutes of trying. */
const ATTEMPTS = 10;
/**
 * For a code exchange's reads, about half a minute, as the apps do: someone
 * is watching a spinner, and the other device's code doesn't wait forever.
 */
export const CODE_ATTEMPTS = 6;
const BACKOFF_MAX_MS = 30_000;

/** Runs `attempt` again after transient failures, backing off, up to `attempts` times in all. */
export async function retrying<T>(attempt: () => Promise<T>, signal: AbortSignal, attempts = ATTEMPTS): Promise<T> {
  let delay = 1000;
  for (let i = 1; ; i++) {
    try {
      return await attempt();
    } catch (e) {
      if (signal.aborted || !(e instanceof RelayError && e.transient) || i >= attempts) throw e;
      await sleep(delay, signal);
      if (signal.aborted) throw e;
      delay = Math.min(delay * 2, BACKOFF_MAX_MS);
    }
  }
}

/**
 * The message the other device leaves in a rendezvous slot, or null once the
 * rendezvous is gone. Retried on network trouble, up to `CODE_ATTEMPTS`. The
 * relay closes the rendezvous as it hands over a slot that's
 * `closedByReading` (a/1), so when that answer got lost, it's gone on the
 * retry: the network failed, not the code. Gone anywhere else is gone.
 */
export async function readSlot(url: string, closedByReading: boolean): Promise<Uint8Array | null> {
  const ask = () => relayRequest(`${url}?wait=25`, null, {}, [204, 404]);
  const never = new AbortController().signal;
  for (;;) {
    let res: Response;
    try {
      res = await ask();
    } catch (e) {
      if (!(e instanceof RelayError && e.transient)) throw e;
      res = await retrying(ask, never, CODE_ATTEMPTS);
      if (res.status === 404 && closedByReading) throw e;
    }
    if (res.status === 404) return null;
    if (res.status === 200) return new Uint8Array(await res.arrayBuffer());
  }
}

/** Resolves after `ms`, or as soon as `signal` aborts. */
function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(timer);
      signal.removeEventListener("abort", done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal.addEventListener("abort", done, { once: true });
  });
}

export function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}
