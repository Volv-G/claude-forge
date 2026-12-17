import { useState } from "react";
import type { PageSpeech } from "../state/usePageSpeech";
import { Modal } from "./ui/Modal";

/** The consent text of the browser engine, in plain words (docs/design/page-speech.md). */
export const SPEECH_CONSENT_TEXT =
  "Dictation uses your browser's speech recognition. In Chrome and Edge your audio is sent to Google or Microsoft to be recognised. Forge never stores audio; the page only receives the text.";

/** The consent text of the local engine (docs/design/page-speech-local.md). */
export const LOCAL_CONSENT_TEXT =
  "Dictation records your voice in this tab and sends it to this Forge server, which turns it into text on this machine. The audio is never stored, and the page only receives the text.";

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
          {speech.engine === "local" && (
            <span className="pv-meter" role="meter" aria-label="Microphone level" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(speech.view.level * 100)}>
              <span className="pv-meter-fill" style={{ width: `${Math.round(speech.view.level * 100)}%` }} />
            </span>
          )}
          <div className="spacer" />
          <button className="btn small danger" onClick={speech.stop}>
            Stop (Esc)
          </button>
        </div>
      )}
      {phase === "transcribing" && (
        <div className="pv-speech transcribing" role="status">
          <span>Transcribing… (microphone off)</span>
          <div className="spacer" />
          <button className="btn small" onClick={speech.stop}>
            Cancel (Esc)
          </button>
        </div>
      )}
      {consent && (
        <Modal title="Allow dictation?" onClose={() => setConsent(false)}>
          <p>{speech.engine === "local" ? LOCAL_CONSENT_TEXT : SPEECH_CONSENT_TEXT}</p>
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
