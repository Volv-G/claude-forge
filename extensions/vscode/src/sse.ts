// A small Server-Sent Events client over fetch (Node's global fetch in the extension host):
// a parser for the wire format and a connection that reconnects with backoff.

export interface SseEvent {
  event: string;
  data: string;
  id?: string;
}

/** Incremental parser of `text/event-stream`: feed it chunks, get complete events back. */
export class SseParser {
  private buf = "";
  private data: string[] = [];
  private event = "";
  private id: string | undefined;
  /** A chunk ended in `\r`: a following `\n` belongs to the same line break. */
  private skipLf = false;

  feed(chunk: string): SseEvent[] {
    const out: SseEvent[] = [];
    if (this.skipLf && chunk.startsWith("\n")) chunk = chunk.slice(1);
    this.skipLf = false;
    this.buf += chunk;
    for (;;) {
      const m = /\r\n|\r|\n/.exec(this.buf);
      if (!m) break;
      // A lone `\r` at the very end may be the first half of `\r\n`.
      if (m[0] === "\r" && m.index === this.buf.length - 1) {
        this.skipLf = true;
      }
      const line = this.buf.slice(0, m.index);
      this.buf = this.buf.slice(m.index + m[0].length);
      this.line(line, out);
    }
    return out;
  }

  private line(line: string, out: SseEvent[]): void {
    if (line === "") {
      if (this.data.length > 0) {
        out.push({ event: this.event || "message", data: this.data.join("\n"), id: this.id });
      }
      this.data = [];
      this.event = "";
      return;
    }
    if (line.startsWith(":")) return; // a comment (keep-alive)
    const colon = line.indexOf(":");
    const field = colon < 0 ? line : line.slice(0, colon);
    let value = colon < 0 ? "" : line.slice(colon + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "data") this.data.push(value);
    else if (field === "event") this.event = value;
    else if (field === "id") this.id = value;
  }
}

/** Delay before reconnect attempt `n` (0-based): 1 s, 2 s, 4 s ... at most 30 s. */
export function backoffMs(attempt: number): number {
  return Math.min(30_000, 1000 * 2 ** Math.min(attempt, 5));
}

export type SseState = "connecting" | "open" | "retrying" | "closed";

export interface SseOptions {
  url: string;
  headers: Record<string, string>;
  onEvent: (e: SseEvent) => void;
  onState?: (state: SseState, detail?: string) => void;
  /** An HTTP error that ends the stream for good (401, 403, 404): no reconnect. */
  onFatal?: (status: number, message: string) => void;
  fetchFn?: typeof fetch;
  delay?: (attempt: number) => number;
}

const FATAL = new Set([401, 403, 404]);

/** One SSE connection, reconnected after errors until `stop()`. */
export class SseClient {
  private abort: AbortController | null = null;
  private stopped = false;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private attempt = 0;

  constructor(private readonly opts: SseOptions) {}

  start(): void {
    this.stopped = false;
    void this.connect();
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.abort?.abort();
    this.abort = null;
    this.opts.onState?.("closed");
  }

  private retry(detail: string): void {
    if (this.stopped) return;
    const ms = (this.opts.delay ?? backoffMs)(this.attempt++);
    this.opts.onState?.("retrying", detail);
    this.timer = setTimeout(() => void this.connect(), ms);
  }

  private async connect(): Promise<void> {
    if (this.stopped) return;
    this.opts.onState?.("connecting");
    const abort = new AbortController();
    this.abort = abort;
    const fetchFn = this.opts.fetchFn ?? fetch;
    let res: Response;
    try {
      res = await fetchFn(this.opts.url, { headers: { Accept: "text/event-stream", ...this.opts.headers }, signal: abort.signal });
    } catch (e) {
      if (!this.stopped) this.retry(errorText(e));
      return;
    }
    if (!res.ok || !res.body) {
      const message = await errorMessage(res);
      if (FATAL.has(res.status)) {
        this.stopped = true;
        this.opts.onFatal?.(res.status, message);
        this.opts.onState?.("closed", message);
      } else {
        this.retry(message);
      }
      return;
    }
    this.attempt = 0;
    this.opts.onState?.("open");
    const parser = new SseParser();
    const decoder = new TextDecoder();
    const reader = res.body.getReader();
    try {
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        for (const ev of parser.feed(decoder.decode(value, { stream: true }))) this.opts.onEvent(ev);
      }
      if (!this.stopped) this.retry("the stream ended");
    } catch (e) {
      if (!this.stopped) this.retry(errorText(e));
    }
  }
}

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

async function errorMessage(res: Response): Promise<string> {
  try {
    const text = await res.text();
    const parsed = JSON.parse(text) as { error?: string };
    return parsed.error ?? `HTTP ${res.status}`;
  } catch {
    return `HTTP ${res.status}`;
  }
}
