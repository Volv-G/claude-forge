import test from "node:test";
import assert from "node:assert/strict";
import {
  canPreview,
  checkBeforeUpload,
  DEFAULT_LIMITS,
  droppedFiles,
  fileExt,
  fileIcon,
  formatSize,
  isScriptLike,
  nextFileLabel,
  pastedFiles,
  splitFiles,
} from "../src/util/attachments.ts";

function clipboard(items: { kind: string; type: string; file?: File | null }[], text = "") {
  return {
    items: items.map((i) => ({ kind: i.kind, type: i.type, getAsFile: () => i.file ?? null })),
    getData: (format: string) => (format === "text/plain" ? text : ""),
  };
}

const png = new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], "shot.png", { type: "image/png" });
const pdf = new File(["%PDF-1.7"], "CV Jane.pdf", { type: "application/pdf" });
const md = new File(["# notes"], "notes.md", { type: "" });

test("splitFiles sends accepted images the image way and the rest as files", () => {
  const heic = { name: "photo.HEIC", type: "" };
  const svg = { name: "logo.svg", type: "image/svg+xml" };
  const r = splitFiles([png, pdf, md, heic, svg]);
  assert.deepEqual(r.images, [png, heic]);
  assert.deepEqual(r.files, [pdf, md, svg]);
});

test("pastedFiles keeps documents and lets text win over a picture of it", () => {
  assert.deepEqual(pastedFiles(clipboard([{ kind: "file", type: "image/png", file: png }])), [png]);
  assert.deepEqual(pastedFiles(clipboard([{ kind: "file", type: "application/pdf", file: pdf }, { kind: "file", type: "image/png", file: null }])), [pdf]);
  // Copied from a document: text plus a picture of it pastes as text; a real file is kept.
  assert.deepEqual(pastedFiles(clipboard([{ kind: "file", type: "image/png", file: png }, { kind: "string", type: "text/plain" }], "a cell")), []);
  assert.deepEqual(pastedFiles(clipboard([{ kind: "file", type: "application/pdf", file: pdf }], "CV Jane.pdf")), [pdf]);
  assert.deepEqual(pastedFiles(clipboard([{ kind: "string", type: "text/plain" }], "hello")), []);
});

test("droppedFiles takes every dropped file", () => {
  assert.deepEqual(droppedFiles({ files: [png, pdf, md] }), [png, pdf, md]);
  assert.deepEqual(droppedFiles({ files: [] }), []);
});

test("formatSize matches the server's descriptions", () => {
  assert.equal(formatSize(0), "0 B");
  assert.equal(formatSize(512), "512 B");
  assert.equal(formatSize(2150), "2.1 KB");
  assert.equal(formatSize(182 * 1024), "182 KB");
  assert.equal(formatSize(3.4 * 1024 * 1024), "3.4 MB");
});

test("fileExt and fileIcon", () => {
  assert.equal(fileExt("cv.pdf.exe"), "exe");
  assert.equal(fileExt("Makefile"), "");
  assert.equal(fileExt(".gitignore"), "");
  assert.equal(fileExt("C:\\docs\\Report.DOCX"), "docx");
  const icons = ["a.pdf", "a.docx", "a.xlsx", "a.csv", "a.pptx", "a.zip", "a.rs", "a.js", "a.png", "a.md", "a.log", "a.bin"].map((n) => fileIcon(n));
  assert.deepEqual(icons, ["pdf", "doc", "sheet", "sheet", "slides", "archive", "code", "code", "image", "text", "text", "generic"]);
  assert.equal(fileIcon("data", "text"), "text");
  assert.equal(fileIcon("blob.bin", "pdf"), "pdf");
});

test("nextFileLabel picks the lowest free file-N, independent of image labels", () => {
  assert.equal(nextFileLabel([]), "file-1");
  assert.equal(nextFileLabel(["image-1", "file-1", "file-3"]), "file-2");
});

test("canPreview and isScriptLike", () => {
  assert.ok(canPreview("text") && canPreview("pdf"));
  assert.ok(!canPreview("zip") && !canPreview("office") && !canPreview(undefined));
  assert.ok(isScriptLike("build.js") && isScriptLike("run.ps1") && isScriptLike("setup.exe"));
  assert.ok(!isScriptLike("notes.md") && !isScriptLike("cv.pdf"));
});

test("checkBeforeUpload refuses denied types, large files and too many files", () => {
  assert.equal(checkBeforeUpload({ name: "cv.pdf", size: 1000 }), null);
  assert.equal(checkBeforeUpload({ name: "app.js", size: 10 }), null, "JavaScript is source code to review");
  assert.match(checkBeforeUpload({ name: "setup.exe", size: 10 })!, /`setup.exe` was refused: executable and script files \(\.exe\) can't be attached/);
  assert.match(checkBeforeUpload({ name: "cv.pdf.exe", size: 10 })!, /\(\.exe\)/);
  assert.match(checkBeforeUpload({ name: "run.ps1", size: 10 })!, /project settings/);
  assert.match(checkBeforeUpload({ name: "empty.txt", size: 0 })!, /is empty/);
  assert.match(checkBeforeUpload({ name: "big.zip", size: 26 * 1024 * 1024 })!, /larger than 25 MB/);
  assert.match(checkBeforeUpload({ name: "a.md", size: 10 }, DEFAULT_LIMITS, 10)!, /At most 10 files per message/);
  assert.match(checkBeforeUpload({ name: "a.md", size: 2 * 1024 * 1024 }, DEFAULT_LIMITS, 2, 49 * 1024 * 1024)!, /can't exceed 50 MB together/);
  // The project's lists: allow overrides a built-in deny, deny refuses an allowed type.
  const project = { ...DEFAULT_LIMITS, allow: ["ps1"], deny: ["zip"] };
  assert.equal(checkBeforeUpload({ name: "run.ps1", size: 10 }, project), null);
  assert.match(checkBeforeUpload({ name: "a.zip", size: 10 }, project)!, /doesn't accept \.zip/);
});
