import test from "node:test";
import assert from "node:assert/strict";
import { imageType, isAcceptedImage, prepareImage, HEIC_ERROR } from "../src/util/images.ts";

test("imageType falls back to extension for HEIC", () => {
  assert.equal(imageType({ type: "", name: "IMG_1.HEIC" }), "image/heic");
  assert.equal(imageType({ type: "image/PNG" }), "image/png");
});

test("isAcceptedImage allows heic/heif", () => {
  assert.ok(isAcceptedImage({ type: "image/heif" }));
  assert.ok(isAcceptedImage({ type: "", name: "a.heic" }));
  assert.ok(!isAcceptedImage({ type: "image/bmp" }));
});

test("prepareImage reports undecodable HEIC clearly", async () => {
  (globalThis as any).createImageBitmap = async () => {
    throw new Error("nope");
  };
  await assert.rejects(prepareImage(new Blob(["x"], { type: "image/heic" })), { message: HEIC_ERROR });
});
