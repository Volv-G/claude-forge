import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";
import "./chat.css";
import "./mobile.css";
import { enableRenderCount, renderCounts } from "./util/renderCount";

// Dev only: `__renders()` in the console lists how often each memoized chat row rendered.
if (import.meta.env.DEV) {
  enableRenderCount();
  (window as unknown as { __renders: typeof renderCounts }).__renders = renderCounts;
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
