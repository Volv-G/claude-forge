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
const readOnly = new URLSearchParams(location.search).has("readonly");
createRoot(document.getElementById("root")!).render(React.createElement(Diagram, { value, readOnly, fit: "none", height: 480, toolbar: false }));
