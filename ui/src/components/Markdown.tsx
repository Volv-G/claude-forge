import { memo } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import { inAppPageRoute } from "../util/pageLinks";
import { isAllowedImageSrc } from "../util/images";
import { isEditorLink } from "../util/editorLinks";
import { InlineCode, NoInlineCopy } from "./InlineCode";
import { useCopy } from "./useCopy";
import { blockSource, isMultiLine, lineCopyText, nodeText, splitLines } from "../util/codeCopy";

function LineButton({ line, index }: { line: string; index: number }) {
  const [state, copy] = useCopy();
  const text = lineCopyText(line);
  if (text === null) return null;
  return (
    <button
      type="button"
      className={`code-line-copy${state === "idle" ? "" : ` ${state}`}`}
      style={{ top: `calc(${index} * var(--code-lh))` }}
      aria-label={`Copy line ${index + 1}`}
      title={state === "error" ? "Copy failed" : state === "done" ? "Copied" : `Copy line ${index + 1}`}
      onClick={() => copy(text)}
    />
  );
}

function CodeBlock({ children }: { children?: React.ReactNode }) {
  const raw = nodeText(children);
  const [state, copy] = useCopy();
  const multi = isMultiLine(raw);
  return (
    <div className="code-block">
      <pre className={multi ? "has-lines" : undefined}>
        {multi && (
          <span className="code-gutter" contentEditable={false}>
            {splitLines(raw).map((l, i) => (
              <LineButton key={i} line={l} index={i} />
            ))}
          </span>
        )}
        <NoInlineCopy.Provider value={true}>{children}</NoInlineCopy.Provider>
      </pre>
      <button
        type="button"
        className={`code-copy${state === "idle" ? "" : ` ${state}`}`}
        aria-label="Copy code"
        onClick={() => copy(blockSource(raw))}
      >
        {state === "done" ? "Copied" : state === "error" ? "Failed" : "Copy"}
        {state === "error" && (
          <span className="code-copy-tip" role="alert">
            Copy failed - select the text and press Ctrl+C
          </span>
        )}
      </button>
    </div>
  );
}

/** react-markdown drops unknown URL schemes; also keep editor deep links. */
function chatUrlTransform(url: string): string {
  return isEditorLink(url) ? url : defaultUrlTransform(url);
}

/**
 * GitHub-flavoured Markdown for chat text. Links open in a new tab (editor links open the editor); images
 * link to the full size; raw HTML is not rendered (no rehype-raw).
 */
export const Markdown = memo(function Markdown({ text, className }: { text: string; className?: string }) {
  return (
    <div className={className ? `md ${className}` : "md"}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        urlTransform={chatUrlTransform}
        components={{
          // Inline code only: inside a link or a fenced block the context turns the button off.
          code: ({ node: _node, className, children }) => <InlineCode className={className}>{children}</InlineCode>,
          a: ({ node: _node, children, ...props }) => {
            // An editor deep link is handed to the OS (no new tab).
            // A page's share link opens inside Forge (same tab, with the top bar).
            const route = isEditorLink(props.href) ? null : inAppPageRoute(props.href, window.location.origin, window.location.href.split("#")[0]);
            const attrs = isEditorLink(props.href) ? props : route ? { ...props, href: route } : { ...props, target: "_blank", rel: "noreferrer noopener" };
            // Inline code inside a link gets no copy button (the link stays clickable).
            return (
              <a {...attrs}>
                <NoInlineCopy.Provider value={true}>{children}</NoInlineCopy.Provider>
              </a>
            );
          },
          pre: ({ node: _node, children }) => <CodeBlock>{children}</CodeBlock>,
          img: ({ node: _node, src, alt }) =>
            src && !isAllowedImageSrc(src) ? (
              <a href={src} target="_blank" rel="noreferrer noopener">
                [image: {alt ?? ""}]({src})
              </a>
            ) : src ? (
              <a className="chat-img-link" href={src} target="_blank" rel="noopener noreferrer" title={`${alt ?? "image"} (open full size)`}>
                <img className="chat-img" src={src} alt={alt ?? ""} loading="lazy" />
              </a>
            ) : null,
        }}
      >
        {text}
      </ReactMarkdown>
    </div>
  );
});
