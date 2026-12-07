import test from "node:test";
import assert from "node:assert/strict";
import { dragHasFiles, droppedImages, pastedImages } from "../src/util/imagePaste.ts";

/** A clipboard as a paste event carries it: `items` (files and strings) and the text, if any. */
function clipboard(items: { kind: string; type: string; file?: File | null }[], text = "") {
  return {
    items: items.map((i) => ({ kind: i.kind, type: i.type, getAsFile: () => i.file ?? null })),
    getData: (format: string) => (format === "text/plain" ? text : ""),
  };
}

const png = new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], "shot.png", { type: "image/png" });
const jpg = new File([new Uint8Array([0xff, 0xd8, 0xff])], "photo.jpg", { type: "image/jpeg" });

test("pastedImages takes the clipboard's image files (Ctrl+V of a screenshot)", () => {
  assert.deepEqual(pastedImages(clipboard([{ kind: "file", type: "image/png", file: png }])), [png]);
  assert.deepEqual(pastedImages(clipboard([{ kind: "file", type: "image/png", file: png }, { kind: "file", type: "image/jpeg", file: jpg }])), [png, jpg]);
});

test("pastedImages leaves text pastes alone", () => {
  // Only text: nothing to attach.
  assert.deepEqual(pastedImages(clipboard([{ kind: "string", type: "text/plain" }], "hello")), []);
  // Copied from a document: text and a picture of it; it pastes as text.
  assert.deepEqual(pastedImages(clipboard([{ kind: "file", type: "image/png", file: png }, { kind: "string", type: "text/plain" }], "a cell")), []);
  // Non-image files and items without a file are skipped.
  const pdf = new File(["%PDF"], "a.pdf", { type: "application/pdf" });
  assert.deepEqual(pastedImages(clipboard([{ kind: "file", type: "application/pdf", file: pdf }, { kind: "file", type: "image/png", file: null }])), []);
});

test("droppedImages takes image files by type or extension", () => {
  const heic = { type: "", name: "IMG_1.HEIC" };
  const noType = { type: "", name: "screen.webp" };
  const txt = { type: "text/plain", name: "notes.txt" };
  const gif = { type: "image/gif", name: "anim.gif" };
  assert.deepEqual(droppedImages({ files: [txt, gif, heic, noType] }), [gif, heic, noType]);
  assert.deepEqual(droppedImages({ files: [txt] }), []);
});

test("dragHasFiles accepts drags of files only", () => {
  assert.ok(dragHasFiles(["text/plain", "Files"]));
  assert.ok(!dragHasFiles(["text/plain", "text/uri-list"]));
});
