import { queryOptions } from "@tanstack/react-query";
import { request } from "@/lib/api/client";

export interface UiEntry {
  plugin: string;
  namespace: string;
  version: string;
  kind: "page" | "widget" | "slot" | "fieldtype";
  key: string;
  title: string;
  entry: string;
  size: "small" | "medium" | "large" | null;
}

export const pluginUiQuery = queryOptions({
  queryKey: ["plugin-ui"],
  queryFn: () => request<{ data: UiEntry[]; origin: string | null }>("/api/plugins/ui"),
  staleTime: 60_000,
});

/** Where a page's files come from: the site's plugin UI origin, or this one. */
export function entryUrl(origin: string | null, e: UiEntry): string {
  const base = origin ?? window.location.origin;
  return `${base}/api/plugin-ui/${encodeURIComponent(e.namespace)}/${encodeURIComponent(e.version)}/${e.entry}`;
}
