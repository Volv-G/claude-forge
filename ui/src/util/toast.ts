/** A tiny toast channel: `showToast` from anywhere, `ToastHost` (mounted once in App) renders it. */
type Listener = (msg: string | null) => void;
const listeners = new Set<Listener>();

export function showToast(msg: string) {
  listeners.forEach((l) => l(msg));
}

export function onToast(l: Listener): () => void {
  listeners.add(l);
  return () => void listeners.delete(l);
}
