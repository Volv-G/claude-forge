import type { ShotMeta } from "../api/types";
import { blockedLabel, shotCaption, shotSize } from "../util/screenshots";
import { Stamp } from "./Stamp";
import { PinMark } from "./chat/ChatPins";

/** A screenshot an agent took, in a chat transcript or an execution log (docs/screenshots.md): a
 *  thumbnail that opens the full PNG, its caption, size and blocked requests. Pinnable like a message. */
export function ScreenshotEntry({ seq, ts, shot, url }: { seq: number; ts: string; shot: ShotMeta; url: string }) {
  const blocked = blockedLabel(shot);
  return (
    <figure className="chat-shot" data-msg={seq} data-pinnable>
      <PinMark seq={seq} />
      <a href={url} target="_blank" rel="noreferrer" title="Open the full screenshot">
        <img src={url} alt={`Screenshot: ${shotCaption(shot)}`} loading="lazy" />
      </a>
      <figcaption className="muted tiny">
        <span className="chat-shot-title">📷 {shotCaption(shot)}</span> · {shotSize(shot)} · {shot.by}
        {blocked && (
          <span className="chat-shot-blocked" title={(shot.blocked ?? []).join("\n")}>
            {" "}
            · {blocked}
          </span>
        )}{" "}
        · <Stamp ts={ts} />
      </figcaption>
    </figure>
  );
}
