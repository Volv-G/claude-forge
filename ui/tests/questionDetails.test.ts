import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { buildAnswer, splitAnswer, takesDetails } from "../src/util/questionDetails.ts";

const img = { label: "image-1", file: "x.png" };
const file = { label: "file-1", id: "f" };
const none = { images: [], files: [] };

test("the details box is for questions with options, unless the asker opted out", () => {
  assert.equal(takesDetails({ options: ["a", "b"] }), true);
  assert.equal(takesDetails({ options: ["a", "b"], allow_details: true }), true);
  assert.equal(takesDetails({ options: ["a", "b"], allow_details: false }), false, "opt-out hides the box");
  assert.equal(takesDetails({ options: [] }), false, "an open question has its own free text");
});

test("single select: details go with the choice, trimmed", () => {
  const a = buildAnswer({ options: ["a", "b"] }, { choices: ["a"], other: "", details: "  because X  ", ...none });
  assert.deepEqual(a, { choices: ["a"], details: "because X" });
  // no details: the answer is as before
  assert.deepEqual(buildAnswer({ options: ["a", "b"] }, { choices: ["a"], other: "", details: "   ", ...none }), { choices: ["a"] });
});

test("multi select: one details text for all chosen options, with attachments", () => {
  const a = buildAnswer({ options: ["a", "b", "c"] }, { choices: ["a", "c"], other: "", details: "both [image-1] [file-1]", images: [img], files: [file] });
  assert.deepEqual(a, { choices: ["a", "c"], details: "both [image-1] [file-1]", images: [img], files: [file] });
});

test("Other… free text still works, alone or with details", () => {
  assert.deepEqual(buildAnswer({ options: ["a"] }, { choices: [], other: " mine ", details: "", ...none }), { choices: [], text: "mine" });
  assert.deepEqual(buildAnswer({ options: ["a", "b"] }, { choices: ["a"], other: "mine", details: "why", ...none }), { choices: ["a"], text: "mine", details: "why" });
});

test("details alone (nothing chosen) and details of an opted-out question are not sent", () => {
  assert.deepEqual(buildAnswer({ options: ["a", "b"] }, { choices: [], other: "", details: "orphan", ...none }), { choices: [] });
  assert.deepEqual(buildAnswer({ options: ["a", "b"], allow_details: false }, { choices: ["a"], other: "", details: "ignored", ...none }), { choices: ["a"] });
  assert.deepEqual(buildAnswer({ options: [] }, { choices: [], other: "free", details: "ignored", ...none }), { choices: [], text: "free" });
});

test("the history splits a recorded answer with details into choice and details", () => {
  assert.deepEqual(splitAnswer("choice: a; c\ndetails: both matter\nsecond line"), { choice: "a; c", details: "both matter\nsecond line" });
  assert.equal(splitAnswer("a; c"), null, "answers without details are shown as before");
  assert.equal(splitAnswer("choice: only"), null);
});

test("the dialog wires the details box: shown by takesDetails, sent through buildAnswer, attachments shared with Other", () => {
  const src = readFileSync(new URL("../src/components/QuestionDialog.tsx", import.meta.url), "utf8");
  assert.match(src, /const detailsBox = takesDetails\(q\)/);
  assert.match(src, /\{detailsBox && \(/, "the box is rendered only when the question takes details");
  assert.match(src, /buildAnswer\(q, \{ choices, other: freeText, details: detailsText, images, files \}\)/);
  assert.match(src, /useAttachments\(imageChat, markers, setErr\)/, "one set of attachments for both boxes");
  assert.match(src, /onPaste=\{onPaste\}[\s\S]*onPaste=\{onPaste\}/, "paste works in both boxes");
  const entry = readFileSync(new URL("../src/components/QuestionEntry.tsx", import.meta.url), "utf8");
  assert.match(entry, /splitAnswer\(entry\.answer\)/);
});
