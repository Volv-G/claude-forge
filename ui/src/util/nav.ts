import { useEffect, useState } from "react";

/** The current location hash (`#/` when empty); re-renders on change. */
export function useHashRoute(): string {
  const [hash, setHash] = useState(() => window.location.hash || "#/");
  useEffect(() => {
    const on = () => setHash(window.location.hash || "#/");
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return hash;
}

export function navigate(hash: string) {
  window.location.hash = hash;
}
