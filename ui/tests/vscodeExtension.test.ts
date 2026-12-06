import test from "node:test";
import assert from "node:assert/strict";
import { EXTENSION_README_URL, fmtBytes, forgeBaseUrl } from "../src/util/vscodeExtension.ts";

test("the Forge URL for the extension drops the hash route, query, index.html and trailing slash", () => {
  assert.equal(forgeBaseUrl("http://127.0.0.1:7391/#/projects/demo"), "http://127.0.0.1:7391");
  assert.equal(forgeBaseUrl("http://127.0.0.1:7391/"), "http://127.0.0.1:7391");
  assert.equal(forgeBaseUrl("https://forge.example.com/forge/#/projects/demo?msg=3"), "https://forge.example.com/forge");
  assert.equal(forgeBaseUrl("https://forge.example.com/forge/index.html?x=1#/users"), "https://forge.example.com/forge");
  assert.equal(forgeBaseUrl("https://forge.example.com/forge"), "https://forge.example.com/forge");
});

test("download sizes read as B, KB, MB", () => {
  assert.equal(fmtBytes(512), "512 B");
  assert.equal(fmtBytes(86_000), "84 KB");
  assert.equal(fmtBytes(1_300_000), "1.2 MB");
});

test("the README link points at the extension's folder", () => {
  assert.match(EXTENSION_README_URL, /extensions\/vscode/);
});
