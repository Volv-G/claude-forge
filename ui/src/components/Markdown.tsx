import { memo } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { inAppPageRoute } from "../util/pageLinks";
import { isAllowedImageSrc } from "../util/images";

/**
 * GitHub-flavoured Markdown for chat text. Links open in a new tab; images
 * link to the full size; raw HTML is not rendered (no rehype-raw).
 */
export const Markdown = memo(function Markdown({ text, className }: { text: string; className?: string }) {
  return (
    <div className={className ? `md ${className}` : "md"}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          a: ({ node: _node, ...props }) => {
            // A page's share link opens inside Forge (same tab, with the top bar).
            const route = inAppPageRoute(props.href, window.location.origin, window.location.href.split("#")[0]);
            return route ? <a {...props} href={route} /> : <a {...props} target="_blank" rel="noreferrer noopener" />;
          },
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
