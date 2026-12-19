import test from "node:test";
import assert from "node:assert/strict";
import {
  attachedReply,
  canPageRemove,
  capsFromLimits,
  capsReply,
  isImageFile,
  KEEPALIVE_MAX_BYTES,
  parsePageMessage,
  rateAllow,
  removedReply,
  statePatchedReply,
  sniffImage,
  thumbSize,
  validAttachmentId,
  type PageLimits,
} from "../src/util/pageHost.ts";

const ID = "3f2b8c1e-9a4d-4e6f-8b7a-1c2d3e4f5a6b";
const LIMITS: PageLimits = { max_file_bytes: 1000, max_files_per_message: 10, max_message_bytes: 5000, remaining_files: 3, remaining_bytes: 1500 };
const FRAME = { name: "frame-window" };
const msg = (data: unknown, over: Partial<{ source: unknown; origin: string }> = {}) => ({ source: FRAME, origin: "null", data, ...over });
const attach = (files: unknown, extra: object = {}) => ({ forge: "page-host", v: 1, type: "attach", req: "r1", files, ...extra });
const blob = (n: number) => new Blob([new Uint8Array(n).fill(65)]);

test("only well-formed messages from the frame's opaque origin are requests", () => {
  const ok = parsePageMessage(msg(attach([{ blob: blob(10), name: "a.txt" }])), FRAME, LIMITS);
  assert.equal(ok?.type, "attach");
  assert.deepEqual(parsePageMessage(msg({ forge: "page-host", v: 1, type: "hello" }), FRAME, LIMITS), { type: "hello" });
  assert.deepEqual(parsePageMessage(msg({ forge: "page-host", v: 1, type: "remove", req: "r2", id: ID }), FRAME, LIMITS), { type: "remove", req: "r2", id: ID });

  // wrong source, wrong origin
  assert.equal(parsePageMessage(msg(attach([{ blob: blob(1), name: "a" }]), { source: {} }), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg(attach([{ blob: blob(1), name: "a" }]), { source: null }), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg(attach([{ blob: blob(1), name: "a" }]), { origin: "https://evil.example" }), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg(attach([{ blob: blob(1), name: "a" }]), { origin: "http://localhost:7300" }), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg({ forge: "page-host", v: 1, type: "hello" }), null, LIMITS), null, "no frame");
  // protocol tag and version
  assert.equal(parsePageMessage(msg({ ...attach([{ blob: blob(1), name: "a" }]), v: 2 }), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg({ ...attach([{ blob: blob(1), name: "a" }]), v: undefined }), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg({ ...attach([{ blob: blob(1), name: "a" }]), forge: "other" }), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg("attach"), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg(null), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg({ forge: "page-host", v: 1, type: "delete-everything" }), FRAME, LIMITS), null);
});

test("attach: exact shape of the files", () => {
  const p = (files: unknown, extra: object = {}) => parsePageMessage(msg(attach(files, extra)), FRAME, LIMITS);
  assert.equal(p([{ blob: "not a blob", name: "a" }]), null, "a non-Blob");
  assert.equal(p([{ blob: { size: 1, type: "text/plain", slice() {} }, name: "a" }]), null, "a Blob look-alike");
  assert.equal(p([{ blob: blob(1), name: 5 }]), null);
  assert.equal(p([{ blob: blob(1), name: "" }]), null);
  assert.equal(p([{ blob: blob(1), name: "x".repeat(256) }]), null, "a long name");
  assert.ok(p([{ blob: blob(1), name: "x".repeat(255) }]));
  assert.equal(p([]), null, "no files");
  assert.equal(p("files"), null);
  assert.equal(p(Array.from({ length: 11 }, () => ({ blob: blob(1), name: "a" }))), null, "too many files");
  assert.ok(p(Array.from({ length: 10 }, () => ({ blob: blob(1), name: "a" }))));
  assert.equal(p([null]), null);
  assert.equal(p([{ blob: blob(1), name: "a" }], { req: "" }), null);
  assert.equal(p([{ blob: blob(1), name: "a" }], { req: "r".repeat(65) }), null);
  assert.equal(p([{ blob: blob(1), name: "a" }], { req: 7 }), null);
});

test("attach: oversize and over-quota files get an error each, the others go on", () => {
  const r = parsePageMessage(
    msg(
      attach([
        { blob: blob(1001), name: "big.bin" }, // over the per-file limit
        { blob: blob(0), name: "empty.txt" },
        { blob: blob(900), name: "a.txt" },
        { blob: blob(700), name: "b.txt" }, // 900 + 700 > 1500 remaining bytes
        { blob: blob(10), name: "c.txt" },
        { blob: blob(10), name: "d.txt" }, // the third and last file the page may still add
        { blob: blob(10), name: "e.txt" }, // over the remaining count
      ]),
    ),
    FRAME,
    LIMITS,
  );
  assert.equal(r?.type, "attach");
  const files = (r as Extract<typeof r, { type: "attach" }>).files;
  assert.deepEqual(
    files.map((f) => [f.name, !!f.error]),
    [
      ["big.bin", true],
      ["empty.txt", true],
      ["a.txt", false],
      ["b.txt", true],
      ["c.txt", false],
      ["d.txt", false],
      ["e.txt", true],
    ],
  );
  assert.match(files[0].error!, /larger than 0 MB|larger than/);
  assert.match(files[6].error!, /can't take more files/);
  // Without known limits nothing is pre-checked (the server still decides).
  const open = parsePageMessage(msg(attach([{ blob: blob(5000), name: "x" }])), FRAME, null) as Extract<ReturnType<typeof parsePageMessage>, { type: "attach" }>;
  assert.equal(open.files[0].error, undefined);
});

test("remove: only uuids; only ids of the current load", () => {
  for (const id of ["../index.json", "", 5, "3F2B8C1E-9A4D-4E6F-8B7A-1C2D3E4F5A6B", ID + "x"]) {
    assert.equal(parsePageMessage(msg({ forge: "page-host", v: 1, type: "remove", req: "r", id }), FRAME, LIMITS), null, String(id));
  }
  assert.ok(validAttachmentId(ID) && !validAttachmentId("nope"));
  const load = new Set([ID]);
  assert.equal(canPageRemove(ID, load), true);
  assert.equal(canPageRemove("00000000-0000-4000-8000-000000000000", load), false, "an id of an earlier load, the details list or another user");
  assert.equal(canPageRemove(ID, new Set()), false, "the set is cleared on every iframe load");
});

test("images need the extension AND the magic bytes; blob.type is never consulted", () => {
  const png = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0]);
  const jpg = Uint8Array.from([0xff, 0xd8, 0xff, 0xe0]);
  const gif = Uint8Array.from(Array.from("GIF89a").map((c) => c.charCodeAt(0)));
  const webp = Uint8Array.from([..."RIFF", 1, 2, 3, 4, ..."WEBP"].map((c) => (typeof c === "string" ? c.charCodeAt(0) : c)));
  const text = new TextEncoder().encode("just some text");
  assert.equal(sniffImage(png), "image/png");
  assert.equal(sniffImage(jpg), "image/jpeg");
  assert.equal(sniffImage(gif), "image/gif");
  assert.equal(sniffImage(webp), "image/webp");
  assert.equal(sniffImage(text), null);
  assert.equal(sniffImage(new Uint8Array(0)), null);
  assert.equal(sniffImage(Uint8Array.from(Array.from("RIFF....WAVE").map((c) => c.charCodeAt(0)))), null);
  assert.ok(isImageFile("shot.PNG", png) && isImageFile("a.jpeg", jpg) && isImageFile("dir\\a.gif", gif) && isImageFile("a.webp", webp));
  assert.ok(!isImageFile("fake.png", text), "a .png with text bytes");
  assert.ok(!isImageFile("shot.txt", png), "image bytes, other extension");
  assert.ok(!isImageFile("shot", png));
  assert.ok(!isImageFile(".png", png), "a dotfile has no extension");
});

test("thumbnails are at most 160 px on the longest edge and never enlarged", () => {
  assert.deepEqual(thumbSize(1600, 800), { width: 160, height: 80 });
  assert.deepEqual(thumbSize(300, 1200), { width: 40, height: 160 });
  assert.deepEqual(thumbSize(100, 50), { width: 100, height: 50 });
  assert.deepEqual(thumbSize(10000, 1), { width: 160, height: 1 });
  assert.deepEqual(thumbSize(0, 0), { width: 1, height: 1 });
  assert.deepEqual(thumbSize(500, 500, 64), { width: 64, height: 64 });
});

test("replies and caps are built from the limits", () => {
  const caps = capsFromLimits(LIMITS, true);
  assert.deepEqual(caps, { enabled: true, ...LIMITS });
  const speech = { enabled: true, engine: "browser" as const, armed: false };
  assert.deepEqual(capsReply(caps, speech), { forge: "page-host", v: 1, type: "caps", upload: caps, speech });
  const off = capsFromLimits(LIMITS, false, "nope");
  assert.equal(off.enabled, false);
  assert.equal(off.reason, "nope");
  assert.equal(capsFromLimits(null, true).enabled, false, "unknown limits: not enabled");
  const file = { id: ID, name: "a.png", size: 3, media_type: "image/png", kind: "image", thumb: "data:image/jpeg;base64,AA==" };
  assert.deepEqual(attachedReply("r1", [{ ok: true, file }, { ok: false, name: "b", error: "no" }]), {
    forge: "page-host",
    v: 1,
    type: "attached",
    req: "r1",
    results: [{ ok: true, file }, { ok: false, name: "b", error: "no" }],
  });
  assert.deepEqual(removedReply("r2", true), { forge: "page-host", v: 1, type: "removed", req: "r2", ok: true });
  assert.deepEqual(removedReply("r2", false, "sent"), { forge: "page-host", v: 1, type: "removed", req: "r2", ok: false, error: "sent" });
});

test("an upload change and a speech change each resend caps with both fields", () => {
  const speech = { enabled: true, engine: "browser" as const, armed: false };
  const armed = { ...speech, armed: true };
  const a = capsReply(capsFromLimits(LIMITS, true), speech) as any;
  const b = capsReply(capsFromLimits({ ...LIMITS, remaining_files: 1 }, true), speech) as any;
  const c = capsReply(capsFromLimits(LIMITS, true), armed) as any;
  for (const m of [a, b, c]) assert.deepEqual(Object.keys(m).sort(), ["forge", "speech", "type", "upload", "v"]);
  assert.equal(b.upload.remaining_files, 1);
  assert.equal(b.speech.armed, false);
  assert.equal(c.speech.armed, true);
  assert.equal(c.upload.remaining_files, LIMITS.remaining_files);
});

const sp = (over: object = {}) => ({ forge: "page-host", v: 1, type: "state.patch", req: "r9", ops: [{ op: "test", path: "d", value: 1 }, { op: "set", path: "d", value: 2 }], ...over });

test("state.patch: exact shape, op count, size, path length and flush", () => {
  const r = parsePageMessage(msg(sp({ flush: true })), FRAME, LIMITS);
  assert.deepEqual(r, { type: "state.patch", req: "r9", ops: [{ op: "test", path: "d", value: 1 }, { op: "set", path: "d", value: 2 }], flush: true });
  assert.equal((parsePageMessage(msg(sp()), FRAME, LIMITS) as any).flush, false);
  assert.equal(parsePageMessage(msg(sp({ extra: 1 })), FRAME, LIMITS), null, "unknown field");
  assert.equal(parsePageMessage(msg(sp({ flush: "yes" })), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg(sp({ ops: [] })), FRAME, LIMITS), null, "no ops");
  assert.equal(parsePageMessage(msg(sp({ ops: Array.from({ length: 21 }, () => ({ op: "set", path: "a", value: 1 })) })), FRAME, LIMITS), null, "more than 20 ops");
  assert.equal(parsePageMessage(msg(sp({ ops: [{ op: "drop", path: "a" }] })), FRAME, LIMITS), null, "unknown op");
  assert.equal(parsePageMessage(msg(sp({ ops: [{ op: "set", path: "a".repeat(257), value: 1 }] })), FRAME, LIMITS), null, "long path");
  assert.equal(parsePageMessage(msg(sp({ ops: [{ op: "set", path: "a", value: "x".repeat(520 * 1024) }] })), FRAME, LIMITS), null, "too large");
  assert.equal(parsePageMessage(msg(sp({ ops: [{ op: "set", path: "a", value: 1, more: 1 }] })), FRAME, LIMITS), null, "unknown op field");
  assert.equal(parsePageMessage(msg(sp({ req: "" })), FRAME, LIMITS), null);
  assert.equal(parsePageMessage(msg(sp(), { origin: "https://x" }), FRAME, LIMITS), null);
});

test("caps carry state, the reply is shaped, the rate limit is a sliding window", () => {
  const speech = { enabled: false, engine: "browser", armed: false } as const;
  assert.deepEqual((capsReply(capsFromLimits(LIMITS, true), speech, { enabled: true }) as any).state, { enabled: true });
  assert.equal("state" in (capsReply(capsFromLimits(LIMITS, true), speech) as object), false);
  assert.deepEqual(statePatchedReply("r", false, "rate"), { forge: "page-host", v: 1, type: "state.patched", req: "r", ok: false, error: "rate" });
  const times: number[] = [];
  assert.deepEqual([0, 1, 2].map((i) => rateAllow(times, i, 2)), [true, true, false]);
  assert.equal(rateAllow(times, 60_001, 2), true, "the window moved on");
  assert.equal(KEEPALIVE_MAX_BYTES, 65536);
});
