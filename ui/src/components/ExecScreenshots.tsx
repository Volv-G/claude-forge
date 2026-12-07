import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { ShotMeta } from "../api/types";
import { shotCaption, shotSize, shotsOfExec } from "../util/screenshots";
import { Section } from "./common";

/** The screenshots an execution's agent took (docs/screenshots.md), as thumbnails that open the PNG.
 *  `refreshKey` changes when the log gets a new screenshot entry. Nothing is shown when there are none. */
export function ExecScreenshots({ runId, execId, refreshKey }: { runId: string; execId: string; refreshKey: number }) {
  const [shots, setShots] = useState<{ shot: ShotMeta; url: string }[]>([]);
  useEffect(() => {
    let alive = true;
    api
      .runScreenshots(runId)
      .then((r) => alive && setShots(shotsOfExec(r.screenshots, execId)))
      .catch(() => alive && setShots([]));
    return () => {
      alive = false;
    };
  }, [runId, execId, refreshKey]);
  if (shots.length === 0) return null;
  return (
    <Section title={`Screenshots (${shots.length})`} defaultOpen>
      <div className="exec-shots">
        {shots.map(({ shot, url }) => (
          <a key={shot.id} className="exec-shot" href={url} target="_blank" rel="noreferrer" title={`${shotCaption(shot)} · ${shotSize(shot)}`}>
            <img src={url} alt={`Screenshot: ${shotCaption(shot)}`} loading="lazy" />
            <span className="muted tiny">{shotCaption(shot)}</span>
          </a>
        ))}
      </div>
    </Section>
  );
}
