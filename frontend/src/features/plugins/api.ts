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

export const pluginKeys = {
  all: ["plugins"] as const,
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
