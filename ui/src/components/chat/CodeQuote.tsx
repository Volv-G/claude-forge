import type { CodeContext } from "../../api/types";
import { contextLine, quoteCards, sourceLabel } from "../../util/codeQuote";

/** The code a chat message is about (a question from VS Code): one card per selected range. */
export function CodeQuote({ context }: { context: CodeContext }) {
  const line = contextLine(context);
  const whole = !context.ranges?.length;
  return (
    <div className="code-quotes">
      {quoteCards(context).map((card) => (
        <div className="code-quote" key={card.ref}>
          <div className="code-quote-head">
            <span className="code-quote-badge">from {sourceLabel(context)}</span>
            <span className="mono code-quote-ref">{whole ? `file ${card.ref}` : card.ref}</span>
            {context.language && <span className="muted tiny">{context.language}</span>}
          </div>
          {card.code !== null ? (
            <pre className="code-quote-code">
              <code>{card.code}</code>
              {card.truncated && <span className="muted">{"\n"}… (truncated)</span>}
            </pre>
          ) : (
            !whole && <div className="muted tiny code-quote-note">code not included</div>
          )}
        </div>
      ))}
      {line && <div className="muted tiny code-quote-meta">{line}</div>}
    </div>
  );
}
