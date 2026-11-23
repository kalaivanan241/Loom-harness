import type { ListParams } from "./types";

/** Query-key factories. Everything about one DocType starts with
 * `["doc", doctype]`, so a realtime event can invalidate all of it at once. */
export const docKeys = {
  all: (doctype: string) => ["doc", doctype] as const,
  lists: (doctype: string) => ["doc", doctype, "list"] as const,
  list: (doctype: string, params: ListParams) => ["doc", doctype, "list", params] as const,
  count: (doctype: string, filters: unknown) => ["doc", doctype, "count", filters] as const,
  aggregate: (doctype: string, params: unknown) => ["doc", doctype, "aggregate", params] as const,
  doc: (doctype: string, name: string) => ["doc", doctype, "one", name] as const,
  activity: (doctype: string, name: string) => ["doc", doctype, "activity", name] as const,
  workflow: (doctype: string, name: string) => ["doc", doctype, "workflow", name] as const,
};

export const metaKeys = {
  all: ["meta"] as const,
  doctype: (name: string) => ["meta", name] as const,
  doctypes: ["meta", "__list__"] as const,
};

export const appKeys = {
  apps: ["apps"] as const,
  session: ["session"] as const,
  theme: ["theme"] as const,
  setting: (key: string) => ["setting", key] as const,
  customization: (doctype: string) => ["customization", doctype] as const,
  rolePermissions: (doctype: string) => ["role-permission", doctype] as const,
  roleView: (role: string) => ["role-permission-by-role", role] as const,
};
