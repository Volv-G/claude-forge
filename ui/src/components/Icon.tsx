import { iconUrl, initialBadge, workerIconName } from "../util/icons";

/** Small square icon (decorative unless `alt` is given); `size` is the CSS size in px (hi-dpi screens get the 128 px file). */
export function Icon({ name, size = 16, alt }: { name: string; size?: number; alt?: string }) {
  return (
    <img
      className="ficon"
      src={iconUrl(name, 64)}
      srcSet={`${iconUrl(name, 64)} 1x, ${iconUrl(name, 128)} 2x`}
      width={size}
      height={size}
      alt={alt ?? ""}
      aria-hidden={alt ? undefined : true}
      draggable={false}
    />
  );
}

/** Avatar of a worker: its type's icon, or a neutral initial-letter badge for custom workers. */
export function WorkerIcon({ name, type, size = 20 }: { name: string; type?: string | null; size?: number }) {
  const icon = workerIconName(type);
  if (icon) return <Icon name={icon} size={size} />;
  return (
    <span className="ficon ficon-initial" aria-hidden="true" style={{ width: size, height: size, fontSize: Math.round(size * 0.55) }}>
      {initialBadge(name)}
    </span>
  );
}
