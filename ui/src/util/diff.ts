/** Line diffs of two texts (improvement proposals, pipeline versions and scopes). */

export type DiffLine = { kind: "same" | "del" | "add"; text: string };

/** A line diff of two texts: common start and end are trimmed, the middle is matched by LCS when it is small. */
export function lineDiff(a: string, b: string): DiffLine[] {
  const x = a === "" ? [] : a.split("\n");
  const y = b === "" ? [] : b.split("\n");
  let s = 0;
  while (s < x.length && s < y.length && x[s] === y[s]) s++;
  let e = 0;
  while (e < x.length - s && e < y.length - s && x[x.length - 1 - e] === y[y.length - 1 - e]) e++;
  const mx = x.slice(s, x.length - e);
  const my = y.slice(s, y.length - e);
  const out: DiffLine[] = x.slice(0, s).map((text) => ({ kind: "same", text }));
  if (mx.length * my.length > 250_000) {
    out.push(...mx.map((text): DiffLine => ({ kind: "del", text })), ...my.map((text): DiffLine => ({ kind: "add", text })));
  } else {
    const n = mx.length;
    const m = my.length;
    const lcs: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) lcs[i][j] = mx[i] === my[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (mx[i] === my[j]) {
        out.push({ kind: "same", text: mx[i] });
        i++;
        j++;
      } else if (lcs[i + 1][j] >= lcs[i][j + 1]) out.push({ kind: "del", text: mx[i++] });
      else out.push({ kind: "add", text: my[j++] });
    }
    while (i < n) out.push({ kind: "del", text: mx[i++] });
    while (j < m) out.push({ kind: "add", text: my[j++] });
  }
  out.push(...x.slice(x.length - e).map((text): DiffLine => ({ kind: "same", text })));
  return out;
}
