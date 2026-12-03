import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";
import { api, setUnauthorizedHandler } from "../api/client";
import { hasRole, type Me, type Role } from "../api/types";

interface AuthState {
  /** `null` until the first /api/auth/me answer. */
  me: Me | null;
  /** Error loading `me` (server unreachable). */
  error: string | null;
  reload: () => Promise<void>;
  logout: () => Promise<void>;
  /** True when the current user has at least `min`. Always true when auth is off. */
  can: (min: Role) => boolean;
  /** The role Prime, pages and project management require (`policy.prime_role`, default admin). */
  primeRole: Role;
  /** True when the user may manage projects, pages and triggers (always true when auth is off). */
  canManagePrime: boolean;
}

const Ctx = createContext<AuthState | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const [me, setMe] = useState<Me | null>(null);
  const [error, setError] = useState<string | null>(null);

  const reload = useCallback(async () => {
    try {
      setMe(await api.me());
      setError(null);
    } catch (e) {
      setError((e as Error).message);
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  // Any 401 from a protected endpoint: the session is gone, show the login page.
  useEffect(() => {
    setUnauthorizedHandler(() => setMe((m) => (m ? { ...m, authenticated: false, user: undefined } : m)));
    return () => setUnauthorizedHandler(null);
  }, []);

  const logout = useCallback(async () => {
    try {
      await api.logout();
    } finally {
      await reload();
    }
  }, [reload]);

  const can = useCallback((min: Role) => !!me && (!me.auth_enabled || hasRole(me.user?.role, min)), [me]);

  const primeRole: Role = me?.policy?.prime_role ?? "admin";
  const canManagePrime = !me?.auth_enabled || hasRole(me?.user?.role, primeRole);

  return <Ctx.Provider value={{ me, error, reload, logout, can, primeRole, canManagePrime }}>{children}</Ctx.Provider>;
}

export function useAuth(): AuthState {
  const v = useContext(Ctx);
  if (!v) throw new Error("useAuth outside AuthProvider");
  return v;
}
