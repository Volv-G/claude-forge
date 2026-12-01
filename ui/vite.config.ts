import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The Rust server (forge serve) listens on 7300 by default and serves ui/dist
// in production; in dev, Vite proxies the API (including SSE) to it.
export default defineConfig({
  // Relative asset URLs so the build works under any prefix (e.g. IIS at /forge/).
  base: "./",
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      "/api": {
        target: process.env.FORGE_API ?? "http://127.0.0.1:7300",
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    chunkSizeWarningLimit: 1500,
  },
});
