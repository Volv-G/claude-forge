// Entry of the browser test page: a real <Diagram> (one group of two nodes) with no toolbar noise and no saving.
import * as React from "react";
import { createRoot } from "react-dom/client";
import { makeDiagram } from "../src/pages-runtime/diagram/component.ts";

const store = {
  useValue: () => undefined,
  useCaps: () => ({ enabled: false, reason: "test page" }),
  patch: async () => {},
};
const { Diagram } = makeDiagram(store);
const value = {
  format: "forge.diagram",
  version: 1,
  nodes: [
    { id: "a", label: "Alpha", kind: "service", x: 120, y: 120 },
    { id: "b", label: "Beta", kind: "service", x: 320, y: 120 },
  ],
  edges: [],
  groups: [{ id: "g1", label: "Backend", members: ["a", "b"] }],
};
const params = new URLSearchParams(location.search);
const readOnly = params.has("readonly");
if (params.has("realistic")) {
  // Matches the standalone preview: toolbar on, default fit, page content above the diagram (so it is offset).
  const rich = {
    format: "forge.diagram",
    version: 1,
    nodes: [
      { id: "web", label: "Web app", kind: "service", x: 80, y: 60 },
      { id: "api", label: "API", kind: "service", x: 300, y: 60 },
      { id: "worker", label: "Worker", kind: "service", x: 300, y: 220 },
      { id: "db", label: "Database", kind: "service", x: 520, y: 140 },
    ],
    edges: [
      { id: "e1", from: "web", to: "api" },
      { id: "e2", from: "api", to: "db" },
      { id: "e3", from: "worker", to: "db", kind: "async" },
    ],
    groups: [{ id: "g1", label: "Backend", members: ["api", "worker"] }],
  };
  const root = document.getElementById("root")!;
  const head = document.createElement("div");
  head.innerHTML = "<h3>Diagram preview</h3><p>Some text above the diagram so that it is offset on the page.</p>";
  root.before(head);
  root.style.border = "1px solid #ccc";
  createRoot(root).render(React.createElement(Diagram, { value: rich, height: 560 }));
} else {
  createRoot(document.getElementById("root")!).render(React.createElement(Diagram, { value, readOnly, fit: "none", height: 480, toolbar: false }));
}
