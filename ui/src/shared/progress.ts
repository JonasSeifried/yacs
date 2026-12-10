// Progress of big transfers, counted as bytes cross the network rather than
// per finished chunk: with 4 MiB chunks, a few in flight at once, a slow
// connection would otherwise show nothing for long and then jump.

/**
 * The share of a transfer done, from the sealed bytes of each chunk that
 * moved so far. Each chunk weighs what it carries of the transfer (its
 * plaintext, or the part of it that belongs to the file being fetched).
 */
export class ChunkTally {
  /** Weights of the chunks that are all through. */
  private complete = 0;
  private finished = new Set<number>();
  private partial = new Map<number, number>();

  constructor(readonly total: number) {}

  /**
   * Chunk `index` has `moved` of its `sealed` bytes through, on this attempt:
   * 0 starts it again (a retry). Counts until `finish`, even when all bytes
   * are out, since the relay may still turn them down.
   */
  update(index: number, moved: number, sealed: number, weight: number) {
    if (this.finished.has(index)) return;
    this.partial.set(index, sealed > 0 ? (weight * Math.min(moved, sealed)) / sealed : 0);
  }

  /** Chunk `index`, which carries `weight` of the transfer, is all through. */
  finish(index: number, weight: number) {
    if (this.finished.has(index)) return;
    this.partial.delete(index);
    this.finished.add(index);
    this.complete += weight;
  }

  /** Bytes of the transfer done, whole and never past the total. */
  get done(): number {
    let sum = this.complete;
    for (const part of this.partial.values()) sum += part;
    return Math.min(this.total, Math.floor(sum));
  }
}

/**
 * Calls `report` at most every `ms` while `update` is called often, and
 * with the latest value once it goes quiet, so a stall still shows where it
 * stopped. `flush` reports now, `cancel` drops what's pending.
 */
export function throttled(report: (done: number) => void, ms = 100) {
  let last = -Infinity;
  let pending: number | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const flush = () => {
    clearTimeout(timer);
    timer = undefined;
    if (pending === null) return;
    last = Date.now();
    report(pending);
    pending = null;
  };
  const update = (done: number) => {
    pending = done;
    const wait = last + ms - Date.now();
    if (wait <= 0) flush();
    else timer ??= setTimeout(flush, wait);
  };
  /** Drops what's pending: the work is over. */
  const cancel = () => {
    clearTimeout(timer);
    timer = undefined;
    pending = null;
  };
  return { update, flush, cancel };
}

/**
 * What a transfer is doing, for its progress bar: "starting" until the first
 * bytes move (the relay is asked, the worker starts, the first chunk is read
 * and sealed), "finishing" once all are through (the relay puts the clip
 * together, the last bytes are saved).
 */
export type TransferPhase = "starting" | "moving" | "finishing";

export function transferPhase(done: number, total: number): TransferPhase {
  // The total is 0 too until the upload worker says how big it is.
  if (done <= 0) return "starting";
  return done >= total ? "finishing" : "moving";
}

/** Whole percent done, never 100 before it's all through. */
export function percentDone(done: number, total: number): number {
  if (total <= 0) return 100;
  return done >= total ? 100 : Math.min(99, Math.floor((done / total) * 100));
}

/** "starting…", "42%" or "finishing…". */
export function phaseText(done: number, total: number): string {
  const phase = transferPhase(done, total);
  return phase === "moving" ? `${percentDone(done, total)}%` : `${phase}…`;
}
