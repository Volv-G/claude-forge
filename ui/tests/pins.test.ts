import test from "node:test";
import assert from "node:assert/strict";
import type { PinView } from "../src/api/types";
import { pinGlyph } from "../src/util/pins.ts";
import { fileActions, fileGlyph, fileKindText, fileOpenUrl, pinRowGlyph, vscodeUrl } from "../src/util/pins.ts";
import { absoluteLink, detectPinRef, execPin, execRef, filterByLabel, labelCounts, logPins, logRef, movedPosition, parseLabels, pinChip, pinKindText, runPin, runRef, safeHref } from "../src/util/pins.ts";

const pin = (over: Partial<PinView>): PinView => ({
  id: "pin_1",
  target: { kind: "run", run_id: "r1" },
  title: "t",
  labels: [],
  pinned_by: { kind: "user", name: "ann" },
  pinned_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  href: "#/runs/r1",
  missing: false,
  resolved: {},
  ...over,
});

test("detects what a pasted ref is", () => {
  const k = (t: string) => detectPinRef(t)?.kind ?? null;
  const l = (t: string) => detectPinRef(t)?.label ?? null;
  assert.equal(l("https://github.com/o/r/pull/12/files"), "GitHub pull request");
  assert.equal(l("https://github.com/o/r/issues/3"), "GitHub issue");
  assert.equal(l("https://github.com/o/r/pull/12/commits/0123456"), "GitHub commit");
  assert.equal(l("https://github.com/o/r/commit/abcdef1"), "GitHub commit");
  assert.equal(l("https://github.com/o/r/blob/main/a.rs#L1-L5"), "GitHub file");
  assert.equal(l("https://github.com/o/r/tree/main/docs"), "GitHub folder");
  assert.equal(l("https://github.com/o/r/releases/tag/v1"), "GitHub release");
  assert.equal(l("https://github.com/o/r"), "GitHub repository");
  assert.equal(k("https://example.com/x"), "url");
  assert.equal(k("https://forge.local/#/projects/p?msg=4"), "chat_message");
  assert.equal(k("#/overseer?msg=4"), "chat_message");
  assert.equal(k("https://f/#/runs/r1"), "run");
  assert.equal(k("https://f/#/runs/r1?exec=code%233"), "execution");
  assert.equal(k("https://f/#/runs/r1?exec=code%233&msg=7"), "log_entry");
  assert.equal(k("run:abc"), "run");
  assert.equal(k("exec:r1/code#3"), "execution");
  assert.equal(k("log:r1/code#3#5"), "log_entry");
  assert.equal(k(""), null);
  assert.equal(k("nonsense"), null);
  assert.equal(k("chat:3"), null);
});

test("labels, links and moving", () => {
  assert.deepEqual(parseLabels(" a, b ,, c "), ["a", "b", "c"]);
  assert.equal(safeHref("#/runs/r"), "#/runs/r");
  assert.equal(safeHref("https://x.dev/a"), "https://x.dev/a");
  assert.equal(safeHref("javascript:alert(1)"), null);
  assert.equal(safeHref("data:text/html,x"), null);
  const base = { origin: "https://forge.example", pathname: "/forge/" };
  assert.equal(absoluteLink("#/runs/r", base), "https://forge.example/forge/#/runs/r");
  assert.equal(absoluteLink("https://github.com/o/r", base), "https://github.com/o/r");
  assert.equal(movedPosition(["a", "b", "c"], "b", -1), 0);
  assert.equal(movedPosition(["a", "b", "c"], "b", 1), 2);
  assert.equal(movedPosition(["a", "b", "c"], "a", -1), null);
  assert.equal(movedPosition(["a", "b", "c"], "c", 1), null);
  assert.equal(movedPosition(["a"], "zz", 1), null);
});

test("label filter", () => {
  const ps = [pin({ id: "1", labels: ["x", "y"] }), pin({ id: "2", labels: ["y"] }), pin({ id: "3" })];
  assert.deepEqual(labelCounts(ps), [["y", 2], ["x", 1]]);
  assert.deepEqual(filterByLabel(ps, "y").map((p) => p.id), ["1", "2"]);
  assert.equal(filterByLabel(ps, null).length, 3);
});

test("chips and kind text", () => {
  assert.equal(pinChip(pin({ missing: true }))?.text, "missing");
  assert.deepEqual(pinChip(pin({ resolved: { status: "failed" } })), { text: "failed", tone: "failed" });
  const gh = pin({ target: { kind: "github", url: "u", owner: "o", repo: "r", entity: "pr", number: 3 }, meta: { state: "merged" } });
  assert.equal(pinChip(gh)?.text, "merged");
  assert.equal(pinKindText(gh), "PR · o/r");
  assert.equal(pinChip(pin({ target: { kind: "url", url: "https://a.b/c" } })), null);
  assert.equal(pinKindText(pin({ target: { kind: "url", url: "https://a.b/c" } })), "a.b");
  assert.equal(pinKindText(pin({ resolved: { pipeline: "dev-loop", label: "fix" } })), "run · dev-loop / fix");
  assert.equal(pinKindText(pin({ target: { kind: "log_entry", run_id: "r", exec_id: "e#1", seq: 3 }, resolved: { node: "code", worker: "coder" } })), "log entry · code · coder");
});

test("pins of runs, executions and log entries", () => {
  const run = pin({ id: "a", target: { kind: "run", run_id: "r1" } });
  const exec = pin({ id: "b", target: { kind: "execution", run_id: "r1", exec_id: "code#1" } });
  const l1 = pin({ id: "c", target: { kind: "log_entry", run_id: "r1", exec_id: "code#1", seq: 4 } });
  const l2 = pin({ id: "d", target: { kind: "log_entry", run_id: "r1", exec_id: "code#2", seq: 4 } });
  const gone = pin({ id: "e", target: { kind: "log_entry", run_id: "r1", exec_id: "code#1", seq: 9 }, missing: true });
  const all = [run, exec, l1, l2, gone];
  assert.equal(runPin(all, "r1")?.id, "a");
  assert.equal(runPin(all, "r2"), null);
  assert.equal(execPin(all, "r1", "code#1")?.id, "b");
  assert.equal(execPin(all, "r1", "code#2"), null);
  assert.deepEqual([...logPins(all, "r1", "code#1")].map(([s, p]) => [s, p.id]), [[4, "c"]]);
  assert.equal(runRef("r1"), "run:r1");
  assert.equal(execRef("r1", "code#1"), "exec:r1/code#1");
  assert.equal(logRef("r1", "code#1", 4), "log:r1/code#1#4");
  // What the UI sends is what the detector (and the server) recognises.
  assert.equal(detectPinRef(runRef("r1"))?.kind, "run");
  assert.equal(detectPinRef(execRef("r1", "code#1"))?.kind, "execution");
  assert.equal(detectPinRef(logRef("r1", "code#1", 4))?.kind, "log_entry");
});

test("the other kinds: detection, chips and text", () => {
  const k = (x: string) => detectPinRef(x)?.kind ?? null;
  assert.equal(k("page:home"), "page");
  assert.equal(k("https://f/#/projects/p/pages/home"), "page");
  assert.equal(k("note:n-1"), "note");
  assert.equal(k("https://f/#/projects/p/knowledge?note=n-1"), "note");
  assert.equal(k("https://f/#/knowledge?note=n-1"), "note");
  assert.equal(k("question:Q3"), "question");
  assert.equal(k("file:src/a.rs#L1-L4"), "file");
  assert.equal(k("https://f/#/knowledge"), "url"); // no note named: just a link
  const q = pin({ target: { kind: "question", scope: "p", question_id: "Q3" }, resolved: { status: "open" } });
  assert.deepEqual(pinChip(q), { text: "open", tone: "running" });
  assert.equal(pinChip(pin({ target: { kind: "question", scope: "p", question_id: "Q3" }, resolved: { status: "answered" } }))?.tone, "muted");
  assert.equal(pinKindText(pin({ target: { kind: "note", project: "p", note_id: "n", scope: "project" } })), "note");
  assert.equal(pinKindText(pin({ target: { kind: "note", note_id: "n", scope: "global" } })), "global note");
  assert.equal(pinGlyph("file"), "🗎");
  // A file pin is not a link: its href is not a route or an http(s) URL.
  assert.equal(safeHref("file:src/a.rs"), null);
});

test("screenshot pins link their image and describe their size", () => {
  const href = "api/runs/r-1/screenshots/123e4567-e89b-12d3-a456-426614174000.png";
  assert.equal(safeHref(href), href);
  assert.equal(safeHref("api/overseer/screenshots/123e4567-e89b-12d3-a456-426614174000.png"), "api/overseer/screenshots/123e4567-e89b-12d3-a456-426614174000.png");
  assert.equal(safeHref("api/runs/r-1/screenshots/../../secret.png"), null);
  assert.equal(safeHref("api/users"), null);
  const shot = pin({ target: { kind: "screenshot", scope: "run:r-1", shot_id: "123e4567-e89b-12d3-a456-426614174000" }, resolved: { width: 1280, height: 800, by: "agent:coder" } });
  assert.equal(pinKindText(shot), "screenshot · 1280×800 · agent:coder");
  assert.equal(pinGlyph("screenshot"), "📷");
});

const filePin = (path: string, resolved: PinView["resolved"], missing = false): PinView =>
  pin({ id: "pin_f1", target: { kind: "file", project: "demo app", path }, title: "report-draft.html", href: "file:report-draft.html", missing, resolved });

test("file pins: detection of absolute paths", () => {
  const k = (t: string) => detectPinRef(t)?.kind ?? null;
  assert.equal(k("C:\\Users\\me\\GitHub\\site\\docs\\draft.html"), "file");
  assert.equal(k("c:/x/y.pdf"), "file");
  assert.equal(k("\\\\srv\\share\\f.docx"), "file");
  assert.equal(k("/home/me/report.pdf"), "file");
  assert.equal(k("file:report/a.html"), "file");
  assert.equal(detectPinRef("C:\\x\\y.pdf")?.label, "file or folder");
  assert.equal(k("not a path"), null);
});

test("file pins: row facts (name, icon, state, kind text)", () => {
  const ok = filePin("C:\\r\\a.html", { status: "ok", path: "C:\\r\\a.html", name: "a.html", preview: "inline", mime: "text/html; charset=utf-8", size: 10 });
  assert.equal(pinRowGlyph(ok), "🌐");
  assert.equal(pinChip(ok), null);
  assert.equal(pinKindText(ok), "HTML file");
  const glyph = (name: string, extra: PinView["resolved"] = {}) => fileGlyph(filePin(name, { status: "ok", name, ...extra }));
  assert.equal(glyph("cv.pdf"), "📕");
  assert.equal(glyph("shot.PNG"), "🖼");
  assert.equal(glyph("cv.docx"), "🗎");
  assert.equal(glyph("dir", { is_dir: true }), "📁");
  assert.equal(pinKindText(filePin("C:\\r\\d", { status: "ok", name: "d", is_dir: true })), "folder");
  // Missing, and no longer allowed: a chip each, and the row says why.
  const gone = filePin("C:\\r\\a.pdf", { status: "missing" }, true);
  assert.deepEqual(pinChip(gone), { text: "missing", tone: "muted" });
  assert.equal(fileKindText(gone), "PDF file · not found");
  const denied = filePin("C:\\other\\a.pdf", { status: "not_allowed", message: "outside" }, true);
  assert.deepEqual(pinChip(denied), { text: "not allowed", tone: "failed" });
  assert.equal(fileKindText(denied), "PDF file · outside the allowed folders");
});

test("file pins: Open goes through the authenticated route by pin id, never by path", () => {
  assert.equal(fileOpenUrl("demo app", "pin_f1"), "api/projects/demo%20app/pins/pin_f1/file");
  assert.equal(fileOpenUrl("demo", "pin_f1", true), "api/projects/demo/pins/pin_f1/file?download=1");
  const pdf = fileActions(filePin("C:\\r\\a.pdf", { status: "ok", path: "C:\\r\\a.pdf", name: "a.pdf", preview: "inline" }));
  assert.equal(pdf.open, "api/projects/demo%20app/pins/pin_f1/file");
  assert.equal(pdf.download, "api/projects/demo%20app/pins/pin_f1/file?download=1");
  assert.equal(pdf.preview, "inline");
  assert.equal(pdf.vscode, "vscode://file/C:/r/a.pdf");
  assert.equal(pdf.path, "C:\\r\\a.pdf");
  assert.ok(!pdf.open?.includes("r/a.pdf") && !pdf.open?.includes("C:"));
  // A download type says so.
  assert.equal(fileActions(filePin("C:\\r\\a.docx", { status: "ok", path: "C:\\r\\a.docx", preview: "download" })).preview, "download");
  // A folder offers VS Code and copy, but no Open.
  const dir = fileActions(filePin("C:\\r\\d", { status: "ok", path: "C:\\r\\d", is_dir: true }));
  assert.equal(dir.open, null);
  assert.equal(dir.vscode, "vscode://file/C:/r/d");
  // Missing or not allowed: nothing opens, not even VS Code; the path can still be copied.
  for (const status of ["missing", "not_allowed"]) {
    const a = fileActions(filePin("C:\\r\\a.pdf", { status, path: "C:\\r\\a.pdf" }, true));
    assert.deepEqual([a.open, a.download, a.vscode, a.path], [null, null, null, "C:\\r\\a.pdf"]);
  }
  // Other kinds have no file actions.
  assert.equal(fileActions(pin({})).open, null);
});

test("file pins: vscode:// links", () => {
  assert.equal(vscodeUrl("C:\\Users\\me\\My Docs\\Lebenslauf äö.html"), "vscode://file/C:/Users/me/My%20Docs/Lebenslauf%20%C3%A4%C3%B6.html");
  assert.equal(vscodeUrl("/home/me/a#b.txt"), "vscode://file/home/me/a%23b.txt");
  assert.equal(vscodeUrl("\\\\srv\\share\\f.docx"), "vscode://file//srv/share/f.docx");
});
