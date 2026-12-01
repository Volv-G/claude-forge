import test from "node:test";
import assert from "node:assert/strict";
import { plainErrorMessage } from "../src/util/httpError.ts";

test("413 gets the upload message", () => {
  assert.equal(
    plainErrorMessage(413, "Request Entity Too Large", "<html><title>IIS 413</title></html>"),
    "The upload is larger than the web server allows (HTTP 413).",
  );
});

test("html uses the title only", () => {
  const html = "<!DOCTYPE html><html><head><title>IIS 10.0 Detailed Error - 502.3</title></head><body><h1>x</h1></body></html>";
  assert.equal(plainErrorMessage(502, "Bad Gateway", html), "HTTP 502 Bad Gateway: IIS 10.0 Detailed Error - 502.3");
});

test("html without title", () => {
  assert.equal(plainErrorMessage(500, "Server Error", "<html><body>boom</body></html>"), "HTTP 500 Server Error");
});

test("plain text is truncated", () => {
  const m = plainErrorMessage(500, "", "x".repeat(500));
  assert.ok(m.startsWith("HTTP 500: xxx"));
  assert.ok(m.length < 230);
});

test("empty body", () => {
  assert.equal(plainErrorMessage(404, "Not Found", ""), "HTTP 404 Not Found");
});
