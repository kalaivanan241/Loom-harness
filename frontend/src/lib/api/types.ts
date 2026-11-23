import type { DocFieldMeta } from "./generated/DocFieldMeta";
import type { DocPermMeta } from "./generated/DocPermMeta";
import type { FieldType } from "./generated/FieldType";
import type { Meta } from "./generated/Meta";

export type { DocFieldMeta, DocPermMeta, FieldType, Meta };
export type { NamingRule } from "./generated/NamingRule";
export type { Rounding } from "./generated/Rounding";

/** DocType metadata as served by `GET /api/doctype/:name`: the Rust `Meta`
 * plus the site's client script. */
export type DocTypeMeta = Meta & { client_script?: string | null };

/** A document as JSON. Currency fields are decimal strings. */
export type Doc = Record<string, unknown> & { id?: string; docstatus?: number };

export type FilterOperator =
  | "="
  | "!="
  | ">"
  | "<"
  | ">="
  | "<="
  | "like"
  | "not like"
  | "in"
  | "not in"
  | "is"
  | "is not"
  | "between";

/** `[field, operator, value]`, the array filter format of the list API. */
export type Filter = [string, FilterOperator, unknown];

export interface ListParams {
  filters?: Filter[];
  fields?: string[];
  orderBy?: string;
  limit?: number;
  offset?: number;
  search?: string;
}

export interface Session {
  user: string;
  roles: string[];
}

export interface ActivityEntry {
  id: number;
  doctype: string;
  docname: string;
  action: string;
  user: string;
  timestamp: string | null;
  data: Record<string, unknown>;
}

export interface WorkspaceItem {
  label: string;
  route: string;
  icon?: string;
  display?: "icons" | "sidebar" | "both";
}

export interface DashboardWidget {
  type: "number" | "shortcut" | "chart";
  label: string;
  doctype?: string;
  filters?: Filter[] | Record<string, unknown>;
  route?: string;
  color?: string;
  span?: number;
  chart_type?: "bar" | "line" | "donut";
  direction?: "horizontal" | "vertical";
  /** Field to group by (charts). */
  field?: string;
  /** `count` (default) or `sum` of `value_field`. */
  aggregate?: "count" | "sum";
  value_field?: string;
}

export interface AppInfo {
  name: string;
  title: string;
  icon?: string;
  color?: string;
  modules?: string[];
  workspace?: WorkspaceItem[];
  dashboard?: DashboardWidget[];
}

export interface Theme {
  brand_name: string;
  logo_url: string;
  primary_color: string;
  font_family: string;
  radius: string;
}

export interface Customization {
  overrides: Record<string, Record<string, unknown>>;
  client_script: string;
  server_script: string;
  /** The app's own values (returned, never saved), to tell overrides from originals. */
  app_fields?: Array<{ fieldname: string; hidden: boolean; reqd: boolean; read_only: boolean; default: unknown }>;
}

export interface RolePermissions {
  doctype: string;
  is_submittable: boolean;
  default_permissions: DocPermMeta[];
  override_permissions: DocPermMeta[] | null;
  roles: string[];
}

export interface RolePermEntry extends DocPermMeta {
  doctype: string;
  is_submittable: boolean;
}

export interface SavedView {
  name: string;
  is_default?: boolean;
  filters: Filter[];
  columns: string[];
  sort_field: string;
  sort_order: "asc" | "desc";
}

export interface AggregateRow {
  key: unknown;
  value: string;
}
