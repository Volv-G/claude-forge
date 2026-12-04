import test from "node:test";
import assert from "node:assert/strict";
import { execModelText, inheritedChoice, modelLabel, parseModelList, sourceText, supportedEfforts } from "../src/util/models.ts";
import type { ModelsInfo, WorkerType } from "../src/api/types/index.ts";

const info: ModelsInfo = {
  aliases: ["haiku", "sonnet", "opus", "fable"],
  efforts: ["low", "medium", "high", "xhigh", "max"],
  effort_support: [
    { model: "haiku", efforts: [] },
    { model: "sonnet", efforts: ["low", "medium", "high"] },
    { model: "claude-haiku", efforts: [] },
    { model: "claude-sonnet", efforts: ["low", "medium", "high"] },
  ],
  auto: "auto",
  default_note: "",
};
const types: WorkerType[] = [{ id: "coder", display_name: "Coder", summary: "s", role: "r", model: "sonnet", allowed_tools: [], disallowed_tools: [] }];

test("supported efforts follow the server table, prefix matched", () => {
  assert.deepEqual(supportedEfforts(info, "haiku"), []);
  assert.deepEqual(supportedEfforts(info, "claude-sonnet-4-5"), ["low", "medium", "high"]);
  assert.deepEqual(supportedEfforts(info, "opus"), info.efforts);
  assert.deepEqual(supportedEfforts(info, "claude-unknown-1"), info.efforts);
  assert.deepEqual(supportedEfforts(info, undefined), info.efforts);
  assert.deepEqual(supportedEfforts(info, "auto"), info.efforts);
});

test("labels and sources", () => {
  assert.equal(modelLabel("opus", "high"), "opus · high");
  assert.equal(modelLabel(undefined, "max"), "max");
  assert.equal(modelLabel(), "default");
  assert.equal(sourceText("project_type_default", "coder"), "from the project default for the coder role");
  assert.equal(sourceText("worker"), "set on this worker");
  assert.equal(sourceText("default"), "Claude Code's default");
});

test("inherited choice: project default, then the role, then Claude's default", () => {
  assert.deepEqual(inheritedChoice("coder", undefined, types), { model: "sonnet", effort: undefined, from: "the coder role" });
  const m = { selection: "off" as const, allowed: [], type_defaults: { coder: { model: "opus", effort: "high" } } };
  assert.deepEqual(inheritedChoice("coder", m, types), { model: "opus", effort: "high", from: "the project default for the coder role" });
  assert.equal(inheritedChoice(undefined, m, types).from, "Claude Code's default");
});

test("execution panel line", () => {
  assert.equal(execModelText(undefined), undefined);
  assert.equal(execModelText({ model: "opus", effort: "high", model_source: "worker" }), "opus · high (worker)");
  assert.equal(execModelText({ model: "sonnet", model_source: "default" }), "sonnet");
  assert.equal(execModelText({ model: "haiku", effort_dropped: true, model_source: "project_type_default" }), "haiku (project type default) — effort dropped: not supported by haiku");
});

test("model lists parse", () => {
  assert.deepEqual(parseModelList(" sonnet, opus  opus ,"), ["sonnet", "opus"]);
  assert.deepEqual(parseModelList(""), []);
});
