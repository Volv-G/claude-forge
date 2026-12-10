import { useEffect, useState } from "react";
import pkg from "../../../package.json";
import { api } from "../../api/client";
import { copyText } from "../../util/format";
import { groupKey, helperInstallInfo, type HelperRelease } from "../../util/grants";

const env = import.meta.env as Record<string, string | undefined>;

/** The install info of this build: the repository from package.json, overridable at build time (docs/access-grants.md). */
const infoFor = (release: HelperRelease | null) =>
  helperInstallInfo({
    repositoryUrl: pkg.repository.url,
    releasesUrl: env.VITE_GRANT_HELPER_RELEASES_URL,
    version: env.VITE_GRANT_HELPER_VERSION,
    sha256: env.VITE_GRANT_HELPER_SHA256,
    release,
  });

const Command = ({ label, text }: { label: string; text: string }) => (
  <div className="grant-cmd">
    <div className="muted small">{label}</div>
    <pre className="grant-key" aria-label={label}>
      {text}
    </pre>
    <button className="btn small" onClick={() => copyText(text)}>
      Copy
    </button>
  </div>
);

/**
 * How to get the grant helper without building it (design: "Download install"): a link to the GitHub release (Forge
 * serves no binary), the checksum if this build knows it, the one-line install command, the optional provenance check
 * and, when given, the pairing key. The trust root of the download is GitHub's CI, not the forge account.
 */
export function HelperInstall({ pairingKey }: { pairingKey?: string | null }) {
  // The newest release is resolved by the server (GitHub API, cached); until then, or if that fails, the build's own info.
  const [release, setRelease] = useState<HelperRelease | null>(null);
  useEffect(() => {
    let live = true;
    api.grantHelperRelease().then((r) => live && setRelease(r), () => {});
    return () => {
      live = false;
    };
  }, []);
  const i = infoFor(release);
  return (
    <div className="grant-install">
      <p>
        <a className="btn primary" href={i.downloadUrl}>
          Download the grant helper
        </a>{" "}
        and <strong>double-click it</strong>, as your normal user (not elevated, not as the forge account). It installs itself, shows a pairing code and opens Forge in your browser: confirm the code there. There is no key to copy.
      </p>
      <div className="muted small">
        {i.sha256 ? (
          <>
            Expected SHA256: <code>{i.sha256}</code>.{" "}
          </>
        ) : (
          <>
            Compare the file's SHA256 with the release's <a href={i.sumsUrl}>SHA256SUMS</a>.{" "}
          </>
        )}
        Forge itself does not serve the file; it comes from the{" "}
        <a href={i.releasePage} target="_blank" rel="noreferrer">
          GitHub release{i.version ? ` ${i.version}` : " (latest)"}
        </a>
        {i.assetName ? ` (${i.assetName})` : ""}. Double-clicking a newer file later upgrades the installed helper.
      </div>
      <details className="grant-install-details">
        <summary className="muted small">Other ways: one PowerShell line, verifying the build, or pasting a key</summary>
        <Command label="Install (PowerShell, as your normal user)" text={i.installCommand} />
        {i.verifyCommand && <Command label="Optional: verify the build provenance first (GitHub CLI)" text={i.verifyCommand} />}
        {pairingKey && (
          <>
            <p>
              The fallback to the code: the installer or the tray's "Pair again…" accepts this pairing key. <strong>It is shown once.</strong>
            </p>
            <pre className="grant-key" aria-label="Pairing key">
              {groupKey(pairingKey)}
            </pre>
          </>
        )}
        <div className="muted small">Prefer to build it yourself? See docs/access-grants.md ("Build from a clone").</div>
      </details>
    </div>
  );
}
