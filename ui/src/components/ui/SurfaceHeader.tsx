import type { ReactNode } from "react";
import type { Crumb } from "../../util/crumbs";

/**
 * The one header of every surface (overseer, project, run, knowledge, pages, agents):
 * `[breadcrumb ›] [icon] title [badges]  ……  [actions]`, with an optional status line below the title.
 * Same height, spacing, typography and border everywhere (styles: `.surface-head` in styles.css).
 */
export function SurfaceHeader({
  crumbs,
  icon,
  title,
  titleTip,
  badges,
  subtitle,
  actions,
  className,
}: {
  crumbs?: Crumb[];
  icon?: ReactNode;
  title: ReactNode;
  titleTip?: string;
  /** Tags, status pills, stats and indicators shown right after the title. */
  badges?: ReactNode;
  /** Status line under the title (one line, ellipsized). */
  subtitle?: ReactNode;
  /** Right-aligned buttons and menus. */
  actions?: ReactNode;
  className?: string;
}) {
  return (
    <header className={`surface-head${className ? ` ${className}` : ""}`}>
      {crumbs && crumbs.length > 0 && (
        <nav className="sh-crumbs" aria-label="Breadcrumb">
          {crumbs.map((c, i) => (
            <span className="sh-crumb" key={i}>
              {c.href ? (
                <a className="sh-link" href={c.href} title={c.title ?? c.label}>
                  {c.label}
                </a>
              ) : (
                <span className={`sh-link${c.muted ? " muted" : ""}`} title={c.title}>
                  {c.label}
                </span>
              )}
              {i < crumbs.length - 1 && <span className="sh-sep">›</span>}
            </span>
          ))}
          {!crumbs[crumbs.length - 1].back && <span className="sh-sep">›</span>}
        </nav>
      )}
      <div className="sh-main">
        <div className="sh-titleline">
          {icon}
          <h1 className="sh-title" title={titleTip}>
            {title}
          </h1>
        </div>
        {subtitle != null && subtitle !== false && <div className="sh-sub">{subtitle}</div>}
      </div>
      {badges != null && badges !== false && <div className="sh-badges">{badges}</div>}
      <div className="spacer" />
      {actions != null && actions !== false && <div className="sh-actions">{actions}</div>}
    </header>
  );
}
