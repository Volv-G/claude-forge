import { defineConfig } from "vite";

// The interactive-pages runtime (React + sucrase + the `forge` module) as ONE classic
// script, served by Forge as /pages-runtime.js. Not an ES module: scripts of the
// sandboxed (opaque-origin) page document would need CORS to load a module.
export default defineConfig({
  define: { "process.env.NODE_ENV": JSON.stringify("production") },
  build: {
    outDir: "dist",
    emptyOutDir: false,
    lib: { entry: "src/pages-runtime/runtime.tsx", name: "ForgePagesRuntime", formats: ["iife"], fileName: () => "pages-runtime.js" },
    chunkSizeWarningLimit: 2000,
  },
});
