// (Plain helpers, no runtime imports: unit-tested with node's type stripping.)

/** Wait this long (ms) to collect a burst of stream events into one state update. */
export const EVENT_BATCH_MS = 250;

export interface Batcher<T> {
  /** Queue an item; the first one of a burst starts the timer. */
  push(item: T): void;
  /** Deliver what is queued now (in order) and stop the timer. */
  flush(): void;
  /** Drop what is queued and stop the timer. */
  cancel(): void;
}

/**
 * Coalesces a burst of items into one `deliver(items)` call after `ms`. `deliver` runs inside one
 * callback, so the dispatches it makes are one React render. `timers` is injectable for tests.
 */
export function createBatcher<T>(
  deliver: (items: T[]) => void,
  ms: number = EVENT_BATCH_MS,
  timers: { set: (fn: () => void, ms: number) => unknown; clear: (id: unknown) => void } = {
    set: (fn, t) => setTimeout(fn, t),
    clear: (id) => clearTimeout(id as ReturnType<typeof setTimeout>),
  },
): Batcher<T> {
  let queue: T[] = [];
  let timer: unknown = null;
  const stop = () => {
    if (timer !== null) timers.clear(timer);
    timer = null;
  };
  const flush = () => {
    stop();
    if (queue.length === 0) return;
    const items = queue;
    queue = [];
    deliver(items);
  };
  return {
    push(item) {
      queue.push(item);
      if (timer === null) timer = timers.set(flush, ms);
    },
    flush,
    cancel() {
      stop();
      queue = [];
    },
  };
}
