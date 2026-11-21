import { create } from "zustand";
import type { Session } from "@/lib/api/types";

/** Who is signed in. Set from `/api/session` by the auth guard. */
interface SessionState {
  user: string | null;
  roles: string[];
  setSession: (session: Session | null) => void;
}

export const useSession = create<SessionState>()((set) => ({
  user: null,
  roles: [],
  setSession: (session) => set({ user: session?.user ?? null, roles: session?.roles ?? [] }),
}));

export function isSystemManager(roles: string[], user: string | null): boolean {
  return (
    user === "Administrator" || roles.includes("Administrator") || roles.includes("System Manager")
  );
}
