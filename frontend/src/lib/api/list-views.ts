import { request } from "./client";
import type { Filter } from "./types";

export type ViewKind = "table" | "board" | "gallery" | "timeline";

/** What a view shows and how. Filters and sort apply to every kind; the
 * rest belongs to one kind. */
export interface ViewConfig {
  filters?: Filter[];
  sort_field?: string;
  sort_order?: "asc" | "desc";
  /** Table: its columns. */
  columns?: string[];
  /** Board: its columns, one per value. Timeline: its lanes. */
  group_by?: string;
  /** Board, gallery and timeline: fields shown on each card. */
  card_fields?: string[];
  /** Board: leave out columns with no cards. */
  hide_empty?: boolean;
  /** Gallery: the picture. */
  image_field?: string;
  /** Gallery: how big the cards are. */
  card_size?: "small" | "medium" | "large";
  /** Timeline: where each bar starts and (optionally) ends. */
  start_field?: string;
  end_field?: string;
  /** Timeline: how much time fits on the screen. */
  scale?: "week" | "month" | "quarter";
  /** Timeline: a Select field that colours the bars. */
  color_by?: string;
}

export interface ListView {
  id: string;
  name: string;
  kind: ViewKind;
  config: ViewConfig;
  /** Everyone who can read the DocType sees it. */
  shared: boolean;
  owner: string;
  is_default: boolean;
  position: number;
  /** This person may change or delete it. */
  editable: boolean;
}

export interface ViewInput {
  name: string;
  kind: ViewKind;
  config: ViewConfig;
  shared: boolean;
  is_default: boolean;
}

const enc = encodeURIComponent;

export const listViewKeys = {
  of: (doctype: string) => ["list-views", doctype] as const,
};

export const listViewsApi = {
  list: async (doctype: string) => (await request<{ data: ListView[] }>(`/api/list-views/${enc(doctype)}`)).data,
  create: async (doctype: string, view: ViewInput) =>
    (await request<{ data: ListView }>(`/api/list-views/${enc(doctype)}`, { method: "POST", body: view })).data,
  update: async (doctype: string, id: string, view: ViewInput) =>
    (await request<{ data: ListView }>(`/api/list-views/${enc(doctype)}/${enc(id)}`, { method: "PUT", body: view })).data,
  remove: async (doctype: string, id: string) =>
    request<{ message: string }>(`/api/list-views/${enc(doctype)}/${enc(id)}`, { method: "DELETE" }),
};
