import test from "node:test";
import assert from "node:assert/strict";
import { imageType, isAcceptedImage, prepareImage, HEIC_ERROR, isAllowedImageSrc } from "../src/util/images.ts";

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

test("isAllowedImageSrc only allows Forge chat images and data/blob URLs", () => {
  assert.ok(isAllowedImageSrc("api/projects/p1/chat/images/a-1.png"));
  assert.ok(isAllowedImageSrc("data:image/png;base64,AAAA"));
  assert.ok(isAllowedImageSrc("blob:http://x/abc"));
  assert.ok(!isAllowedImageSrc("https://evil.example/t.gif"));
  assert.ok(!isAllowedImageSrc("//evil.example/api/projects/p/chat/images/a.png"));
  assert.ok(!isAllowedImageSrc("api/projects/p/chat/images/../../x"));
  assert.ok(!isAllowedImageSrc("data:text/html,hi"));
});
