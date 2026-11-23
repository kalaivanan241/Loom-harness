import { request } from "./client";
import type { WorkflowStatus } from "./generated/WorkflowStatus";
import type {
  ActivityEntry,
  AggregateRow,
  AppInfo,
  Customization,
  Doc,
  DocTypeMeta,
  Filter,
  ListParams,
  RolePermEntry,
  RolePermissions,
  Session,
  Theme,
  DocPermMeta,
} from "./types";

const enc = encodeURIComponent;

function listQuery(params: ListParams) {
  return {
    filters: params.filters && params.filters.length ? JSON.stringify(params.filters) : undefined,
    fields: params.fields ? JSON.stringify(params.fields) : undefined,
    order_by: params.orderBy,
    limit: params.limit,
    offset: params.offset,
    search_term: params.search,
  };
}

export const api = {
  session: () => request<Session>("/api/session"),
  login: (email: string, password: string) =>
    request<{ message: string }>("/api/auth/login", { method: "POST", body: { email, password } }),
  logout: () => request<void>("/api/auth/logout", { method: "POST" }),

  meta: async (doctype: string) =>
    (await request<{ data: DocTypeMeta }>(`/api/doctype/${enc(doctype)}`)).data,

  list: async (doctype: string, params: ListParams, signal?: AbortSignal) =>
    (
      await request<{ data: Doc[] }>(`/api/resource/${enc(doctype)}`, {
        query: listQuery(params),
        signal,
      })
    ).data,

  get: async (doctype: string, name: string) =>
    (await request<{ data: Doc }>(`/api/resource/${enc(doctype)}/${enc(name)}`)).data,

  insert: async (doctype: string, doc: Doc) =>
    (await request<{ data: Doc }>(`/api/resource/${enc(doctype)}`, { method: "POST", body: doc }))
      .data,

  update: async (doctype: string, name: string, doc: Doc) =>
    (
      await request<{ data: Doc }>(`/api/resource/${enc(doctype)}/${enc(name)}`, {
        method: "PUT",
        body: doc,
      })
    ).data,

  remove: (doctype: string, name: string) =>
    request<void>(`/api/resource/${enc(doctype)}/${enc(name)}`, { method: "DELETE" }),

  submit: async (doctype: string, name: string) =>
    (
      await request<{ data: Doc }>(`/api/resource/${enc(doctype)}/${enc(name)}/submit`, {
        method: "POST",
      })
    ).data,

  cancel: async (doctype: string, name: string) =>
    (
      await request<{ data: Doc }>(`/api/resource/${enc(doctype)}/${enc(name)}/cancel`, {
        method: "POST",
      })
    ).data,

  amend: async (doctype: string, name: string) =>
    (
      await request<{ data: Doc }>(`/api/resource/${enc(doctype)}/${enc(name)}/amend`, {
        method: "POST",
      })
    ).data,

  count: async (doctype: string, filters?: Filter[] | Record<string, unknown>, search?: string) =>
    (
      await request<{ data: { value: string } }>(`/api/aggregate/${enc(doctype)}`, {
        query: { filters: filters ? JSON.stringify(filters) : undefined, search },
      })
    ).data,

  aggregate: async (
    doctype: string,
    params: {
      groupBy?: string;
      aggregate?: "count" | "sum";
      field?: string;
      filters?: Filter[] | Record<string, unknown>;
    },
  ) =>
    (
      await request<{ data: AggregateRow[] }>(`/api/aggregate/${enc(doctype)}`, {
        query: {
          group_by: params.groupBy,
          aggregate: params.aggregate,
          field: params.field,
          filters: params.filters ? JSON.stringify(params.filters) : undefined,
        },
      })
    ).data,

  /** The workflow state and the actions this user can take now. */
  workflowStatus: async (doctype: string, name: string) =>
    (await request<{ data: WorkflowStatus }>(`/api/resource/${enc(doctype)}/${enc(name)}/workflow`)).data,

  workflowAction: async (doctype: string, name: string, action: string, comment?: string) =>
    (
      await request<{ data: Doc }>(`/api/resource/${enc(doctype)}/${enc(name)}/workflow`, {
        method: "POST",
        body: { action, comment },
      })
    ).data,

  activity: async (doctype: string, name: string, limit = 50) =>
    (
      await request<{ data: ActivityEntry[] }>(`/api/activity/${enc(doctype)}/${enc(name)}`, {
        query: { limit },
      })
    ).data,

  comment: (doctype: string, name: string, content: string) =>
    request<{ message: string }>(`/api/activity/${enc(doctype)}/${enc(name)}/comment`, {
      method: "POST",
      body: { content },
    }),

  apps: async () => (await request<{ data: AppInfo[] }>("/api/apps")).data,

  theme: async () => (await request<{ data: Partial<Theme> | null }>("/api/config/theme")).data,
  saveTheme: (theme: Theme) => request<unknown>("/api/config/theme", { method: "PUT", body: theme }),

  setting: async <T>(key: string) =>
    (await request<{ data: T | null }>(`/api/settings/${enc(key)}`)).data,
  saveSetting: (key: string, value: unknown) =>
    request<unknown>(`/api/settings/${enc(key)}`, { method: "PUT", body: value }),

  customization: async (doctype: string) =>
    (await request<{ data: Customization | null }>(`/api/customize/${enc(doctype)}`)).data,
  saveCustomization: (doctype: string, value: Customization) =>
    request<unknown>(`/api/customize/${enc(doctype)}`, { method: "PUT", body: value }),
  exportCustomization: (doctype: string) =>
    request<{ message: string }>(`/api/customize/${enc(doctype)}/export`, { method: "POST" }),

  rolePermissions: async (doctype: string) =>
    (await request<{ data: RolePermissions }>(`/api/role-permission/${enc(doctype)}`)).data,
  saveRolePermissions: (doctype: string, permissions: DocPermMeta[]) =>
    request<unknown>(`/api/role-permission/${enc(doctype)}`, {
      method: "PUT",
      body: { permissions },
    }),
  resetRolePermissions: (doctype: string) =>
    request<unknown>(`/api/role-permission/${enc(doctype)}`, { method: "DELETE" }),
  permissionsByRole: async (role: string) =>
    (
      await request<{ data: { roles: string[]; permissions: RolePermEntry[] } }>(
        `/api/role-permission-by-role/${enc(role)}`,
      )
    ).data,

  saveDocType: (meta: Partial<DocTypeMeta> & { name: string }, isNew: boolean) =>
    isNew
      ? request<unknown>("/api/resource/DocType", { method: "POST", body: meta })
      : request<unknown>(`/api/resource/DocType/${enc(meta.name)}`, { method: "PUT", body: meta }),

  upload: async (file: File) => {
    const form = new FormData();
    form.append("file", file);
    return (await request<{ data: { file_url: string } }>("/api/upload", { method: "POST", body: form }))
      .data;
  },
};
