/** Editor deep links (`vscode://file/<path>:<line>`, also VS Code Insiders) that open a file in the local editor. */
const EDITOR_LINK = /^(vscode|vscode-insiders):\/\/[^\s]+$/i;

/** True for an editor deep link; chat Markdown keeps these (react-markdown drops unknown schemes by default). */
export function isEditorLink(url: string | undefined | null): boolean {
  return !!url && EDITOR_LINK.test(url);
}
