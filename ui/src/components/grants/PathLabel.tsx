import { Fragment } from "react";
import { copyText } from "../../util/format";
import { pathSegments, splitPath } from "../../util/paths";

/** A file path for narrow places: the file name stands out, the folder is dimmed and breaks after each separator
 *  (mid-word only as a last resort), at most two lines; the full path is the tooltip and a copy button copies it. */
export function PathLabel({ path, title }: { path: string; title?: string }) {
  const { dir, name } = splitPath(path);
  return (
    <span className="path-label">
      <span className="path-label-text" title={title ?? path}>
        <code>
          {pathSegments(dir).map((seg, i) => (
            <Fragment key={i}>
              <span className="path-dir">{seg}</span>
              <wbr />
            </Fragment>
          ))}
          {name && <strong className="path-name">{name}</strong>}
        </code>
      </span>
      <button type="button" className="btn small path-copy" title="Copy the full path" aria-label="Copy the full path" onClick={() => copyText(path)}>
        Copy
      </button>
    </span>
  );
}
