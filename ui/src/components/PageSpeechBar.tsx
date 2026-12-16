import { useState } from "react";
import type { PageSpeech } from "../state/usePageSpeech";
import { Modal } from "./ui/Modal";

/** The consent text, in plain words (docs/design/page-speech.md). */
export const SPEECH_CONSENT_TEXT =
  "Dictation uses your browser's speech recognition. In Chrome and Edge your audio is sent to Google or Microsoft to be recognised. Forge never stores audio; the page only receives the text.";

/**
 * Forge's own dictation chrome above the page frame: the enable prompt for a page that asked to listen, and
 * the recording indicator with Stop. The page can't style, hide or click it.
 */
export function PageSpeechBar({ speech, title }: { speech: PageSpeech; title: string }) {
  const [consent, setConsent] = useState(false);
  const { phase } = speech.view;
  if (phase === "idle" && !consent) return null;
  const enable = () => (speech.hasConsent() ? speech.enable() : setConsent(true));
  return (
    <>
      {phase === "waiting" && (
        <div className="pv-speech" role="status">
          <span>
            <span className="strong">{title}</span> wants to use dictation.
          </span>
          <div className="spacer" />
          <button className="btn small primary" onClick={enable}>
            Enable dictation
          </button>
          <button className="btn small" onClick={speech.deny}>
            No
          </button>
        </div>
      )}
      {phase === "listening" && (
        <div className="pv-speech listening" role="status">
          <span className="pv-rec">●</span>
          <span>
            Listening · dictating into <span className="strong">{title}</span>
          </span>
          <div className="spacer" />
          <button className="btn small danger" onClick={speech.stop}>
            Stop (Esc)
          </button>
        </div>
      )}
      {consent && (
        <Modal title="Allow dictation?" onClose={() => setConsent(false)}>
          <p>{SPEECH_CONSENT_TEXT}</p>
          <div className="pv-row">
            <button
              className="btn primary"
              onClick={() => {
                speech.grantConsent();
                setConsent(false);
                speech.enable();
              }}
            >
              Allow
            </button>
            <button
              className="btn"
              onClick={() => {
                setConsent(false);
                speech.deny();
              }}
            >
              Not now
            </button>
          </div>
        </Modal>
      )}
    </>
  );
}
