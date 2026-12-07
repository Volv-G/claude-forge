import test from "node:test";
import assert from "node:assert/strict";
import { isEditorLink } from "../src/util/editorLinks.ts";

test("editor deep links are recognised", () => {
  assert.ok(isEditorLink("vscode://file/C:/Users/demo/repo"));
  assert.ok(isEditorLink("vscode://file/C:/Users/demo/repo/src/main.rs:12"));
  assert.ok(isEditorLink("VSCode-Insiders://file/D:/work/app"));
});

test("other links are not editor links", () => {
  for (const u of ["https://example.com", "javascript:alert(1)", "vscode:", "vscode://", "file:///C:/x", "", undefined, null]) {
    assert.equal(isEditorLink(u), false, String(u));
  }
});
