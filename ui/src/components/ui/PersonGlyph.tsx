/** A small "person" glyph (head and shoulders) in the current text colour: marks a human review step. */
export function PersonGlyph({ size = 12, title }: { size?: number; title?: string }) {
  return (
    <svg className="person-glyph" width={size} height={size} viewBox="0 0 16 16" fill="currentColor" role={title ? "img" : undefined} aria-label={title} aria-hidden={title ? undefined : true}>
      {title && <title>{title}</title>}
      <circle cx="8" cy="4.6" r="3.1" />
      <path d="M1.8 15.2c0-3.6 2.8-6 6.2-6s6.2 2.4 6.2 6z" />
    </svg>
  );
}
