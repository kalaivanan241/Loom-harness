import { keepPreviousData, queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "./resource";
import { appKeys, docKeys, metaKeys } from "./keys";
import type { Doc, Filter, ListParams } from "./types";

export const metaQuery = (doctype: string) =>
  queryOptions({
    queryKey: metaKeys.doctype(doctype),
    queryFn: () => api.meta(doctype),
    staleTime: 5 * 60_000,
  });

export const docQuery = (doctype: string, name: string) =>
  queryOptions({
    queryKey: docKeys.doc(doctype, name),
    queryFn: () => api.get(doctype, name),
  });

export const listQuery = (doctype: string, params: ListParams) =>
  queryOptions({
    queryKey: docKeys.list(doctype, params),
    queryFn: ({ signal }) => api.list(doctype, params, signal),
    placeholderData: keepPreviousData,
  });

export const sessionQuery = queryOptions({
  queryKey: appKeys.session,
  queryFn: api.session,
  staleTime: 60_000,
  retry: false,
});

export const appsQuery = queryOptions({
  queryKey: appKeys.apps,
  queryFn: api.apps,
  staleTime: 60_000,
});

/** DocType names (the list API returns registry entries for "DocType"). */
export const doctypesQuery = queryOptions({
  queryKey: metaKeys.doctypes,
  queryFn: async () => {
    const rows = await api.list("DocType", { limit: 500 });
    return rows
      .map((r) => ({
        name: String(r.name ?? r.id),
        module: String(r.module ?? ""),
        isChildTable: Boolean(r.is_child_table),
        isSubmittable: Boolean(r.is_submittable),
      }))
      .sort((a, b) => a.name.localeCompare(b.name));
  },
  staleTime: 60_000,
});

export function useMeta(doctype: string) {
  return useQuery(metaQuery(doctype));
}

export function useDocList(doctype: string, params: ListParams, enabled = true) {
  return useQuery({ ...listQuery(doctype, params), enabled });
}

export function useCount(doctype: string, filters?: Filter[] | Record<string, unknown>, search?: string) {
  return useQuery({
    queryKey: [...docKeys.count(doctype, filters ?? null), search ?? null],
    queryFn: () => api.count(doctype, filters, search),
  });
}

export function useSetting<T>(key: string) {
  return useQuery({
    queryKey: appKeys.setting(key),
    queryFn: () => api.setting<T>(key),
  });
}

export function useSaveSetting<T>(key: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (value: T) => api.saveSetting(key, value),
    // Settings are per-user preferences: update the cache optimistically.
    onMutate: async (value) => {
      await qc.cancelQueries({ queryKey: appKeys.setting(key) });
      const previous = qc.getQueryData(appKeys.setting(key));
      qc.setQueryData(appKeys.setting(key), value);
      return { previous };
    },
    onError: (_e, _v, context) => qc.setQueryData(appKeys.setting(key), context?.previous),
  });
}

/** Mutations for one document. Each one refreshes the document and the
 * DocType's lists; the realtime event does the same for other tabs. */
export function useDocMutations(doctype: string) {
  const qc = useQueryClient();
  const settle = (doc?: Doc) => {
    if (doc?.id) qc.setQueryData(docKeys.doc(doctype, String(doc.id)), doc);
    return qc.invalidateQueries({ queryKey: docKeys.lists(doctype) });
  };
  return {
    insert: useMutation({ mutationFn: (doc: Doc) => api.insert(doctype, doc), onSuccess: settle }),
    update: useMutation({
      mutationFn: ({ name, doc }: { name: string; doc: Doc }) => api.update(doctype, name, doc),
      onSuccess: settle,
    }),
    remove: useMutation({
      mutationFn: (name: string) => api.remove(doctype, name),
      onSuccess: (_d, name) => {
        qc.removeQueries({ queryKey: docKeys.doc(doctype, name) });
        return qc.invalidateQueries({ queryKey: docKeys.all(doctype) });
      },
    }),
    submit: useMutation({ mutationFn: (name: string) => api.submit(doctype, name), onSuccess: settle }),
    cancel: useMutation({ mutationFn: (name: string) => api.cancel(doctype, name), onSuccess: settle }),
    amend: useMutation({ mutationFn: (name: string) => api.amend(doctype, name), onSuccess: settle }),
  };
}
