import { memo, useEffect, useRef, useState } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import { inAppPageRoute } from "../util/pageLinks";
import { isAllowedImageSrc } from "../util/images";
import { isEditorLink } from "../util/editorLinks";
import { blockSource, copyToClipboard, isMultiLine, lineCopyText, nodeText, splitLines } from "../util/codeCopy";

type CopyState = "idle" | "done" | "error";

/** Copy `text` on demand; `state` is "done"/"error" for a moment afterwards. */
function useCopy(): [CopyState, (text: string) => void] {
  const [state, setState] = useState<CopyState>("idle");
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const copy = (text: string) => {
    void copyToClipboard(text).then((ok) => {
      setState(ok ? "done" : "error");
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setState("idle"), ok ? 1400 : 2500);
    });
  };
  return [state, copy];
}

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
        {children}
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
          a: ({ node: _node, ...props }) => {
            // An editor deep link is handed to the OS (no new tab).
            if (isEditorLink(props.href)) return <a {...props} />;
            // A page's share link opens inside Forge (same tab, with the top bar).
            const route = inAppPageRoute(props.href, window.location.origin, window.location.href.split("#")[0]);
            return route ? <a {...props} href={route} /> : <a {...props} target="_blank" rel="noreferrer noopener" />;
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
