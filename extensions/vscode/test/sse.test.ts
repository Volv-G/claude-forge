import test from "node:test";
import assert from "node:assert/strict";
import { SseClient, SseParser, backoffMs, type SseEvent } from "../src/sse";

test("events split across chunks, with CRLF, multi-line data and comments", () => {
  const p = new SseParser();
  const got: SseEvent[] = [];
  for (const chunk of ["event: snap", "shot\r\ndata: {\"a\":", "1}\r", "\n\r\n", ": keep-alive\n\n", "data: line1\ndata: line2\nid: 7\n\n"]) {
    got.push(...p.feed(chunk));
  }
  assert.deepEqual(got, [
    { event: "snapshot", data: '{"a":1}', id: undefined },
    { event: "message", data: "line1\nline2", id: "7" },
  ]);
});

test("an event without data is not dispatched; a space after the colon is optional", () => {
  const p = new SseParser();
  assert.deepEqual(p.feed("event: x\n\n"), []);
  assert.deepEqual(p.feed("event:y\ndata:z\n\n"), [{ event: "y", data: "z", id: undefined }]);
  assert.deepEqual(p.feed("data\n\n"), [{ event: "message", data: "", id: undefined }]);
});

test("backoff doubles up to 30 s", () => {
  assert.deepEqual([0, 1, 2, 3, 4, 5, 6, 20].map(backoffMs), [1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
});

function streamResponse(chunks: string[], status = 200): Response {
  const enc = new TextEncoder();
  const body = new ReadableStream<Uint8Array>({
    start(c) {
      for (const ch of chunks) c.enqueue(enc.encode(ch));
      c.close();
    },
  });
  return new Response(body, { status, headers: { "content-type": "text/event-stream" } });
}

test("the client reconnects after the stream ends and after network errors", async () => {
  const events: string[] = [];
  const states: string[] = [];
  let calls = 0;
  const fetchFn = (async (_url: string, init: RequestInit) => {
    calls++;
    assert.equal((init.headers as Record<string, string>).Authorization, "Bearer t");
    if (calls === 2) throw new Error("connection refused");
    return streamResponse([`event: snapshot\ndata: ${calls}\n\n`]);
  }) as unknown as typeof fetch;
  await new Promise<void>((resolve) => {
    const client = new SseClient({
      url: "http://x/api/projects/p/chat/events",
      headers: { Authorization: "Bearer t" },
      fetchFn,
      delay: () => 1,
      onState: (s) => states.push(s),
      onEvent: (e) => {
        events.push(e.data);
        if (events.length === 2) {
          client.stop();
          resolve();
        }
      },
    });
    client.start();
  });
  assert.deepEqual(events, ["1", "3"]);
  assert.equal(calls, 3);
  assert.ok(states.includes("retrying") && states.includes("open"));
});

test("401/403/404 end the stream without reconnecting", async () => {
  let calls = 0;
  const fetchFn = (async () => {
    calls++;
    return new Response(JSON.stringify({ error: "authentication required" }), { status: 401 });
  }) as unknown as typeof fetch;
  const fatal = await new Promise<[number, string]>((resolve) => {
    new SseClient({ url: "http://x", headers: {}, fetchFn, delay: () => 1, onEvent: () => {}, onFatal: (s, m) => resolve([s, m]) }).start();
  });
  await new Promise((r) => setTimeout(r, 20));
  assert.deepEqual(fatal, [401, "authentication required"]);
  assert.equal(calls, 1);
});
