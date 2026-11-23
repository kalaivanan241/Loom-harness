import { queryOptions } from "@tanstack/react-query";
import { request } from "@/lib/api/client";

export interface PluginRow {
  name: string;
  version: string;
  state: "enabled" | "disabled";
  disabled_reason: string | null;
  last_errors: string[];
  active: boolean;
  waiting_for: string[];
  error: string | null;
  last_day: { invocations: number; errors: number };
}

export interface Quota {
  name: "http_calls_per_minute" | "llm_tokens_per_day" | "emails_per_day";
  limit: number;
  used: number;
}

export interface PluginDetail {
  name: string;
  version: string;
  state: "enabled" | "disabled";
  disabled_reason: string | null;
  last_errors: string[];
  modified: string;
  manifest: {
    title: string;
    description?: string;
    namespace: string;
    requires?: string[];
    provides?: { key: string; version: string }[];
  };
  permissions: { permission: string; description: string }[];
  /** Its slots and field types run in the desk. */
  trusted: boolean;
  quotas: Quota[];
  here: {
    active: boolean;
    waiting_for: string[];
    error: string | null;
    registrations: { kind: string; key: string }[];
    pool: {
      idle: number;
      created: number;
      discarded: number;
      peak_running: number;
      cpu_ms: number;
      peak_memory: number;
      bytecode_bytes: number;
    } | null;
  } | null;
  settings: Record<string, unknown>;
  /** The fields of its settings DocType; empty when it has no settings. */
  settings_fields: SettingsField[];
  /** The secrets it may read, and whether each is set (never their values). */
  secrets: { name: string; set: boolean }[];
  versions: { version: string; package: string; installed_by: string; created: string }[];
  audit: { action: string; user: string; detail: Record<string, unknown>; created: string }[];
}

export interface UsagePoint {
  t: string;
  invocations: number;
  errors: number;
  cpu_ms: number;
  host_calls: number;
  http_calls: number;
  llm_tokens: number;
  peak_memory: number;
}

export interface Usage {
  hours: number;
  bucket: "minute" | "hour";
  data: UsagePoint[];
  totals: Omit<UsagePoint, "t" | "peak_memory">;
}

export interface LogLine {
  id: number;
  level: "debug" | "info" | "warn" | "error";
  message: string;
  fields: Record<string, unknown>;
  user: string;
  created: string;
}

export interface SettingsField {
  fieldname: string;
  fieldtype: string;
  label?: string | null;
  description?: string | null;
  options?: string | null;
  default?: unknown;
  reqd?: boolean;
}

/** A package as the desk shows it before installing: built in, or uploaded. */
export interface PackageInfo {
  name: string;
  version: string;
  title: string;
  description?: string | null;
  doctypes: string[];
  permissions: { permission: string; description: string }[];
  requires?: string[];
  readme?: string | null;
}

export interface CatalogEntry extends PackageInfo {
  /** The version installed here, if any. */
  installed: string | null;
  action: "install" | "upgrade" | "installed";
  /** A changeset installing it that waits for approval. */
  pending: string | null;
}

export interface Uploaded extends PackageInfo {
  sha256: string;
  signature: { status: "signed" | "untrusted" | "unsigned" | "invalid"; publisher?: string; fingerprint?: string; error?: string };
}

export interface Drafted {
  changeset: string;
  title: string;
  upgrades: string | null;
}

export const pluginKeys = {
  all: ["plugins"] as const,
  catalog: ["plugins", "~catalog"] as const,
  one: (name: string) => ["plugins", name] as const,
  usage: (name: string, hours: number) => ["plugins", name, "usage", hours] as const,
  log: (name: string) => ["plugins", name, "log"] as const,
};

export const pluginsQuery = queryOptions({
  queryKey: pluginKeys.all,
  queryFn: () => request<{ data: PluginRow[] }>("/api/plugins").then((r) => r.data),
  refetchInterval: 30_000,
});

export const pluginQuery = (name: string) =>
  queryOptions({
    queryKey: pluginKeys.one(name),
    queryFn: () => request<PluginDetail>(`/api/plugins/${encodeURIComponent(name)}`),
    refetchInterval: 30_000,
  });

export const usageQuery = (name: string, hours: number) =>
  queryOptions({
    queryKey: pluginKeys.usage(name, hours),
    queryFn: () => request<Usage>(`/api/plugins/${encodeURIComponent(name)}/usage`, { query: { hours } }),
    refetchInterval: 60_000,
  });

export const logQuery = (name: string) =>
  queryOptions({
    queryKey: pluginKeys.log(name),
    queryFn: () => request<{ data: LogLine[] }>(`/api/plugins/${encodeURIComponent(name)}/log`).then((r) => r.data.slice(-200).reverse()),
    refetchInterval: 10_000,
  });

export const catalogQuery = queryOptions({
  queryKey: pluginKeys.catalog,
  queryFn: () => request<{ data: CatalogEntry[] }>("/api/plugins/catalog").then((r) => r.data),
});

export function installFromCatalog(name: string) {
  return request<Drafted>(`/api/plugins/catalog/${encodeURIComponent(name)}/install`, { method: "POST" });
}

/** Upload a .loomplugin; the server checks it and keeps it until it's installed. */
export async function uploadPackage(file: Blob): Promise<Uploaded> {
  const res = await fetch("/api/plugins/packages", {
    method: "POST",
    headers: { Accept: "application/json", "Content-Type": "application/octet-stream" },
    body: file,
    credentials: "include",
  });
  const data = (await res.json().catch(() => ({}))) as Partial<Uploaded> & { error?: string; errors?: string[] };
  if (!res.ok) {
    const why = data.errors?.length ? `: ${data.errors.join("; ")}` : "";
    throw new Error(`${data.error ?? `The upload failed (${res.status})`}${why}`);
  }
  return data as Uploaded;
}

export function installPackage(sha256: string) {
  return request<Drafted>(`/api/plugins/packages/${sha256}/install`, { method: "POST" });
}

export function saveSettings(name: string, settings: Record<string, unknown>) {
  return request<{ message: string }>(`/api/plugins/${encodeURIComponent(name)}/settings`, { method: "PUT", body: settings });
}

export function setSecret(name: string, secret: string, value: string) {
  return request<{ message: string }>(`/api/plugins/${encodeURIComponent(name)}/secrets/${encodeURIComponent(secret)}`, {
    method: "PUT",
    body: { value },
  });
}

export function clearSecret(name: string, secret: string) {
  return request<{ message: string }>(`/api/plugins/${encodeURIComponent(name)}/secrets/${encodeURIComponent(secret)}`, {
    method: "DELETE",
  });
}

export function setTrusted(name: string, trusted: boolean) {
  return request<{ trusted: boolean }>(`/api/plugins/${encodeURIComponent(name)}/trust`, { method: "POST", body: { trusted } });
}

export function disableNow(name: string, reason: string) {
  return request<{ message: string }>(`/api/plugins/${encodeURIComponent(name)}/disable`, { method: "POST", body: { reason } });
}

/** 1,284 / 12.9K / 4.2M */
export function compact(n: number): string {
  return new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 }).format(n);
}

export function bytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}
