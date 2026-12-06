import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { VscodeExtensionInfo } from "../api/types";
import { copyToClipboard } from "../util/codeCopy";
import { EXTENSION_README_URL, fmtBytes, forgeBaseUrl } from "../util/vscodeExtension";
import { Modal } from "./ui/Modal";

/**
 * The VS Code extension this Forge ships: download, and the three setup steps (API token, Install
 * from VSIX, "Forge: Sign in" with this Forge's URL).
 */
export function VscodeExtensionDialog({ onClose, onOpenTokens }: { onClose: () => void; onOpenTokens: () => void }) {
  const [info, setInfo] = useState<VscodeExtensionInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const url = forgeBaseUrl(window.location.href);

  useEffect(() => {
    api
      .vscodeExtension()
      .then(setInfo)
      .catch((e: Error) => setError(e.message));
  }, []);

  return (
    <Modal title="VS Code extension" onClose={onClose} className="vscode-ext">
      <p className="muted small">
        Ask this Forge's Prime about code from VS Code: select lines, press <kbd>Ctrl+Alt+Q</kbd>, read the answer in the
        Prime panel.
      </p>
      {error && <div className="callout error">{error}</div>}
      {!info && !error && <div className="muted pad">Loading…</div>}
      {info && (
        <div className="vscode-download">
          {info.available ? (
            <a className="btn primary" href={info.url} download={info.file_name}>
              Download {info.file_name}
            </a>
          ) : (
            <div className="callout">
              This Forge was built without the extension (version {info.version}). Build it with{" "}
              <code>npm ci &amp;&amp; npm run build</code> in <code>extensions/vscode</code>, or get the{" "}
              <code>forge-vscode-vsix</code> artifact of a CI run.
            </div>
          )}
          {info.available && (
            <span className="muted small">
              version {info.version}
              {info.size !== null && ` · ${fmtBytes(info.size)}`}
            </span>
          )}
        </div>
      )}
      <ol className="setup-steps">
        <li>
          Create an API token for VS Code (it is shown once).{" "}
          <button className="btn small" onClick={onOpenTokens}>
            API tokens…
          </button>
        </li>
        <li>
          In VS Code: <span className="strong">Extensions</span> view → <code>…</code> menu →{" "}
          <span className="strong">Install from VSIX…</span> and pick the downloaded file (or{" "}
          <code>code --install-extension {info?.file_name ?? "forge-vscode.vsix"}</code>).
        </li>
        <li>
          Run <span className="strong">Forge: Sign in (API token)</span>, enter this Forge's URL and paste the token:
          <div className="token-value">
            <code>{url}</code>
            <button className="btn small" onClick={() => void copyToClipboard(url).then((ok) => setCopied(ok))}>
              {copied ? "Copied" : "Copy"}
            </button>
          </div>
        </li>
      </ol>
      <p className="muted small">
        Then open a folder that is a project's workspace or worktree (or a clone of its repository). More in the{" "}
        <a href={EXTENSION_README_URL} target="_blank" rel="noreferrer">
          extension's README
        </a>
        .
      </p>
    </Modal>
  );
}
