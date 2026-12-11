/** Split a file path into its folder part (with the trailing separator) and the file name. */
export function splitPath(path: string): { dir: string; name: string } {
  const i = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
  if (i < 0 || i === path.length - 1) return { dir: path, name: "" };
  return { dir: path.slice(0, i + 1), name: path.slice(i + 1) };
}

/** The path cut into pieces that each end after a separator (\ or /): break points go between them. */
export function pathSegments(dir: string): string[] {
  return dir.match(/[^\\/]*[\\/]|[^\\/]+$/g) ?? [];
}
