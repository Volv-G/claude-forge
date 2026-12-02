import { transform } from "sucrase";

/** Compile page TSX to a CommonJS function body; `React` and `require` are provided by the runtime. */
export function compilePage(source: string): string {
  return transform(source, { transforms: ["typescript", "jsx", "imports"], jsxRuntime: "classic", production: true }).code;
}

const ALLOWED = new Set(["react", "forge"]);

/** Evaluate compiled code; only `react` and `forge` can be required. Returns the default export. */
export function loadPage(code: string, modules: Record<string, unknown>, React: unknown): unknown {
  const require = (name: string) => {
    if (!ALLOWED.has(name) || !(name in modules)) throw new Error(`pages may only import \`react\` and \`forge\`, not \`${name}\``);
    return modules[name];
  };
  const exports: { default?: unknown } = {};
  new Function("require", "exports", "React", code)(require, exports, React);
  if (typeof exports.default !== "function") throw new Error("the page must `export default function Page() { … }`");
  return exports.default;
}
