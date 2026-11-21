import type { DocPermMeta } from "@/lib/api/types";

type Perm = "read" | "write" | "create" | "delete" | "submit" | "cancel" | "amend";

function isAdmin(roles: string[], user: string | null) {
  return user === "Administrator" || roles.includes("Administrator");
}

/** Mirrors the server's level-0 document permission check. The server is
 * authoritative; this only decides which buttons to show. */
export function can(perms: DocPermMeta[], roles: string[], user: string | null, ptype: Perm): boolean {
  if (isAdmin(roles, user)) return true;
  return perms.some((p) => p.permlevel === 0 && p[ptype] && roles.includes(p.role));
}

/** Permlevels whose fields the user can read (any level implies 0). */
export function readLevels(perms: DocPermMeta[], roles: string[], user: string | null): Set<number> {
  if (isAdmin(roles, user)) return new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
  const levels = new Set<number>();
  for (const p of perms) if (p.read && roles.includes(p.role)) levels.add(p.permlevel);
  if (levels.size > 0) levels.add(0);
  return levels;
}

export function writeLevels(perms: DocPermMeta[], roles: string[], user: string | null): Set<number> {
  if (isAdmin(roles, user)) return new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
  const levels = new Set<number>();
  for (const p of perms) if (p.write && roles.includes(p.role)) levels.add(p.permlevel);
  return levels;
}
