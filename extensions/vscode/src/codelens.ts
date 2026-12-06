// "Forge: N questions" above the lines of the active file that were asked about from this
// workspace (from the loaded thread). A hint, not an anchored comment: lenses stay on the
// line numbers of the question even when the file changes.

import * as vscode from "vscode";
import { questionsByLine } from "./thread";
import type { LogEntry } from "./types";

export interface LensSource {
  /** The loaded transcript of the project the document's folder maps to (if it is the shown one). */
  entriesFor(doc: vscode.TextDocument): LogEntry[];
  /** The document's path relative to the Forge root, if its folder is mapped. */
  forgePathOf(doc: vscode.TextDocument): string | undefined;
}

export class QuestionLenses implements vscode.CodeLensProvider {
  private readonly changed = new vscode.EventEmitter<void>();
  readonly onDidChangeCodeLenses = this.changed.event;

  constructor(private readonly source: LensSource) {}

  refresh(): void {
    this.changed.fire();
  }

  provideCodeLenses(doc: vscode.TextDocument): vscode.CodeLens[] {
    if (!vscode.workspace.getConfiguration("forge").get<boolean>("codeLens", true)) return [];
    const path = this.source.forgePathOf(doc);
    if (!path) return [];
    const lenses: vscode.CodeLens[] = [];
    for (const [line, seqs] of questionsByLine(this.source.entriesFor(doc), path)) {
      if (line > doc.lineCount) continue;
      const range = new vscode.Range(line - 1, 0, line - 1, 0);
      const n = seqs.length;
      lenses.push(
        new vscode.CodeLens(range, {
          title: `Forge: ${n} question${n === 1 ? "" : "s"}`,
          tooltip: "Show the latest in the Prime panel",
          command: "forge.showQuestion",
          arguments: [seqs[seqs.length - 1]],
        }),
      );
    }
    return lenses;
  }
}
