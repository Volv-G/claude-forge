// Bundles the extension (src/extension.ts -> dist/extension.js, CommonJS for VS Code's
// extension host) or, with --test, the unit tests (test/*.test.ts -> dist-test/) and runs
// them with Node's built-in test runner.
//
//   node esbuild.mjs               development bundle with source maps
//   node esbuild.mjs --production  minified bundle, no source maps (what `npm run build` packages)
//   node esbuild.mjs --test        bundle and run the unit tests

import * as esbuild from "esbuild";
import { spawnSync } from "node:child_process";
import { readdirSync, rmSync } from "node:fs";
import { join } from "node:path";

const args = new Set(process.argv.slice(2));
const production = args.has("--production");

if (args.has("--test")) {
  const files = readdirSync("test").filter((f) => f.endsWith(".test.ts"));
  rmSync("dist-test", { recursive: true, force: true });
  await esbuild.build({
    entryPoints: files.map((f) => join("test", f)),
    outdir: "dist-test",
    bundle: true,
    platform: "node",
    format: "cjs",
    target: "node20",
    sourcemap: "inline",
    // The tests cover the pure modules; `vscode` must never be imported by them.
    external: ["vscode"],
    logLevel: "warning",
  });
  const outputs = files.map((f) => join("dist-test", f.replace(/\.ts$/, ".js")));
  const r = spawnSync(process.execPath, ["--test", ...outputs], { stdio: "inherit" });
  process.exit(r.status ?? 1);
} else {
  await esbuild.build({
    entryPoints: ["src/extension.ts"],
    outfile: "dist/extension.js",
    bundle: true,
    platform: "node",
    format: "cjs",
    target: "node20",
    external: ["vscode"],
    minify: production,
    sourcemap: !production,
    logLevel: "warning",
  });
}
