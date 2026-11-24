import { useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  flexRender,
  getCoreRowModel,
  useReactTable,
  type ColumnDef,
  type RowSelectionState,
  type SortingState,
} from "@tanstack/react-table";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp, Columns3, Download, Plus, Save, Settings2, Trash2, Wrench } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { PageHeader } from "@/components/shell/page-header";
import { errorMessage } from "@/lib/api/client";
import { docKeys } from "@/lib/api/keys";
import { listQuery, useCount, useMeta } from "@/lib/api/queries";
import { listViewKeys, listViewsApi, type ListView, type ViewInput, type ViewKind } from "@/lib/api/list-views";
import { api } from "@/lib/api/resource";
import type { Doc, DocFieldMeta, DocTypeMeta, Filter } from "@/lib/api/types";
import { columnFields, fieldLabel, isStatusField, listViewFields, statusTone } from "@/lib/meta/fields";
import { formatValue } from "@/lib/meta/format";
import { can } from "@/lib/meta/perms";
import { cn } from "@/lib/utils";
import { isSystemManager, useSession } from "@/stores/session";
import { loadClientScript } from "@/features/doc/client-script";
import { download, toCsv } from "./csv";
import { FilterBar } from "./filter-bar";
import { PluginSlot, usePluginUi } from "@/features/plugins/trusted";
import { filtersOf, type ListSearch } from "./search";
import { BoardView } from "./views/board";
import { GalleryView } from "./views/gallery";
import { viewFields } from "./views/kinds";
import { TimelineView } from "./views/timeline";
import { ViewBar } from "./views/view-bar";
import { ViewEditor } from "./views/view-editor";

const TONES: Record<string, string> = {
  green: "bg-emerald-100 text-emerald-800 dark:bg-emerald-500/15 dark:text-emerald-300",
  blue: "bg-blue-100 text-blue-800 dark:bg-blue-500/15 dark:text-blue-300",
  red: "bg-red-100 text-red-800 dark:bg-red-500/15 dark:text-red-300",
  amber: "bg-amber-100 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300",
  gray: "bg-muted text-muted-foreground",
};

const DOCSTATUS = ["Draft", "Submitted", "Cancelled"] as const;

export interface DocListProps {
  doctype: string;
  search: ListSearch;
  onSearchChange: (next: ListSearch) => void;
}

export function DocList({ doctype, search, onSearchChange }: DocListProps) {
  const meta = useMeta(doctype);
  if (meta.error) {
    return (
      <div className="p-6">
        <Alert variant="destructive">
          <AlertDescription>{errorMessage(meta.error)}</AlertDescription>
        </Alert>
      </div>
    );
  }
  if (!meta.data) {
    return (
      <div className="space-y-2 p-6">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-64 w-full" />
      </div>
    );
  }
  return <DocListInner doctype={doctype} meta={meta.data} search={search} onSearchChange={onSearchChange} />;
}

function DocListInner({ doctype, meta, search, onSearchChange }: DocListProps & { meta: DocTypeMeta }) {
  const navigate = useNavigate();
  const qc = useQueryClient();
  const { user, roles } = useSession();
  const [rowSelection, setRowSelection] = useState<RowSelectionState>({});
  const [confirmDelete, setConfirmDelete] = useState(false);
  // The view being made or changed in the editor.
  const [editing, setEditing] = useState<{ view: ListView | null; kind: ViewKind; fromCurrent?: boolean } | null>(null);
  const [deleting, setDeleting] = useState<ListView | null>(null);

  const filters = filtersOf(search);
  const page = search.page ?? 1;
  const size = search.size ?? 20;
  const sortField = search.sort ?? meta.sort_field ?? "modified";
  const sortOrder = search.order ?? (meta.sort_order as "asc" | "desc" | null) ?? "desc";
  const set = (patch: Partial<ListSearch>) => onSearchChange({ ...search, ...patch });

  const allColumns = useMemo(() => columnFields(meta), [meta]);
  const visibleCols = useMemo<DocFieldMeta[]>(() => {
    if (search.cols && search.cols.length > 0) {
      return search.cols.map((c) => allColumns.find((f) => f.fieldname === c)).filter((f): f is DocFieldMeta => Boolean(f));
    }
    return listViewFields(meta);
  }, [search.cols, allColumns, meta]);

  const fields = useMemo(() => {
    const names = ["id", ...visibleCols.map((c) => c.fieldname)];
    if (meta.is_submittable) names.push("docstatus");
    if (meta.title_field) names.push(meta.title_field);
    return [...new Set(names)];
  }, [visibleCols, meta]);

  // Views: the DocType's shared ones and the person's own.
  const views = useQuery({ queryKey: listViewKeys.of(doctype), queryFn: () => listViewsApi.list(doctype) });
  const allViews = views.data ?? [];
  const activeView = allViews.find((v) => v.id === search.view) ?? null;
  const kind: ViewKind = activeView?.kind ?? "table";

  const params = {
    fields,
    filters,
    orderBy: `${sortField} ${sortOrder}`,
    limit: size,
    offset: (page - 1) * size,
    search: search.q,
  };
  const list = useQuery({ ...listQuery(doctype, params), enabled: kind === "table" });
  // Counted with the search too, so the total and the pages match the rows.
  const count = useCount(doctype, filters.length ? filters : undefined, search.q);
  const total = count.data ? Number(count.data.value) : undefined;
  const pages = total !== undefined ? Math.max(1, Math.ceil(total / size)) : undefined;
  const rows = list.data ?? [];

  // Open the default view when the list is opened without any state: the
  // person's own, else the shared one.
  const appliedDefault = useRef(false);
  useEffect(() => {
    if (appliedDefault.current || !views.isSuccess) return;
    appliedDefault.current = true;
    const pristine = !search.view && !search.filters && !search.sort && !search.cols && !search.q;
    const def = allViews.find((v) => v.is_default && !v.shared) ?? allViews.find((v) => v.is_default && v.shared);
    if (pristine && def) applyView(def);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [views.isSuccess]);

  const script = useMemo(() => loadClientScript(meta.client_script), [meta.client_script]);
  const listButtons = script.buttons.filter((b) => b.view !== "form");

  const sorting: SortingState = [{ id: sortField, desc: sortOrder === "desc" }];
  const rowActions = usePluginUi("slot").entries.some((e) => e.key === "list.row.actions");
  const columns = useMemo<ColumnDef<Doc>[]>(() => {
    const defs: ColumnDef<Doc>[] = [
      {
        id: "__select",
        header: ({ table }) => (
          <Checkbox
            aria-label="Select all"
            checked={table.getIsAllPageRowsSelected() || (table.getIsSomePageRowsSelected() && "indeterminate")}
            onCheckedChange={(v) => table.toggleAllPageRowsSelected(v === true)}
          />
        ),
        cell: ({ row }) => (
          <Checkbox
            aria-label={`Select ${String(row.original.id)}`}
            checked={row.getIsSelected()}
            onCheckedChange={(v) => row.toggleSelected(v === true)}
            onClick={(e) => e.stopPropagation()}
          />
        ),
        size: 36,
        enableSorting: false,
      },
      {
        id: "id",
        header: "ID",
        cell: ({ row }) => (
          <Link
            to="/app/$doctype/$name"
            params={{ doctype, name: String(row.original.id) }}
            className="font-medium text-primary hover:underline"
            onClick={(e) => e.stopPropagation()}
          >
            {meta.title_field && row.original[meta.title_field] ? String(row.original[meta.title_field]) : String(row.original.id)}
          </Link>
        ),
      },
    ];
    for (const c of visibleCols) {
      defs.push({
        id: c.fieldname,
        header: fieldLabel(c),
        cell: ({ row }) => {
          const v = row.original[c.fieldname];
          if (isStatusField(c) && v) {
            return (
              <Badge variant="secondary" className={TONES[statusTone(v)]}>
                {String(v)}
              </Badge>
            );
          }
          return (
            <span className={cn(["Int", "Float", "Currency", "Percent"].includes(c.fieldtype) && "block text-right tabular-nums")}>
              {formatValue(v, c)}
            </span>
          );
        },
      });
    }
    if (meta.is_submittable) {
      defs.push({
        id: "docstatus",
        header: "Status",
        cell: ({ row }) => {
          const d = Number(row.original.docstatus ?? 0);
          return (
            <Badge variant="secondary" className={TONES[d === 1 ? "blue" : d === 2 ? "red" : "amber"]}>
              {DOCSTATUS[d] ?? "Draft"}
            </Badge>
          );
        },
      });
    }
    if (rowActions) {
      // Trusted plugins' actions for each row.
      defs.push({
        id: "plugin-actions",
        header: "",
        enableSorting: false,
        cell: ({ row }) => (
          <div className="flex justify-end gap-1" onClick={(e) => e.stopPropagation()}>
            <PluginSlot name="list.row.actions" props={{ doctype, doc: row.original }} className="flex gap-1" />
          </div>
        ),
      });
    }
    return defs;
  }, [visibleCols, meta, doctype, rowActions]);

  const table = useReactTable({
    data: rows,
    columns,
    getRowId: (r) => String(r.id),
    state: { rowSelection, sorting },
    onRowSelectionChange: setRowSelection,
    manualSorting: true,
    manualPagination: true,
    enableRowSelection: true,
    getCoreRowModel: getCoreRowModel(),
  });

  const selectedIds = Object.keys(rowSelection).filter((k) => rowSelection[k]);
  const selectedRows = rows.filter((r) => selectedIds.includes(String(r.id)));

  const toggleSort = (id: string) => {
    if (id.startsWith("__")) return;
    set({ sort: id, order: sortField === id && sortOrder === "desc" ? "asc" : "desc", page: 1 });
  };

  async function bulkDelete() {
    setConfirmDelete(false);
    let failed = 0;
    for (const id of selectedIds) {
      try {
        await api.remove(doctype, id);
      } catch (e) {
        failed++;
        toast.error(`${id}: ${errorMessage(e)}`);
      }
    }
    setRowSelection({});
    await qc.invalidateQueries({ queryKey: docKeys.all(doctype) });
    toast.success(`Deleted ${selectedIds.length - failed} of ${selectedIds.length}`);
  }

  function applyView(v: ListView | null) {
    if (!v) return onSearchChange({});
    const c = v.config;
    onSearchChange({
      view: v.id,
      filters: c.filters && c.filters.length ? c.filters : undefined,
      cols: v.kind === "table" && c.columns?.length ? c.columns.filter((x) => x !== "id") : undefined,
      sort: c.sort_field,
      order: c.sort_order,
      page: 1,
    });
  }

  // The view's filters, sort or columns changed here and not saved yet.
  const viewChanged =
    activeView !== null &&
    (JSON.stringify(activeView.config.filters ?? []) !== JSON.stringify(filters) ||
      (activeView.config.sort_field ?? null) !== (search.sort ?? null) ||
      (activeView.config.sort_order ?? null) !== (search.order ?? null) ||
      (activeView.kind === "table" && JSON.stringify(activeView.config.columns ?? []) !== JSON.stringify(search.cols ?? [])));

  const saveView = useMutation({
    mutationFn: ({ view, input }: { view: ListView | null; input: ViewInput }) =>
      view ? listViewsApi.update(doctype, view.id, input) : listViewsApi.create(doctype, input),
    onSuccess: (saved, { view }) => {
      void qc.invalidateQueries({ queryKey: listViewKeys.of(doctype) });
      setEditing(null);
      toast.success(view ? `Saved “${saved.name}”` : `Made the view “${saved.name}”`);
      applyView(saved);
    },
    onError: (e) => toast.error(errorMessage(e)),
  });
  const removeView = useMutation({
    mutationFn: (v: ListView) => listViewsApi.remove(doctype, v.id),
    onSuccess: (_r, v) => {
      void qc.invalidateQueries({ queryKey: listViewKeys.of(doctype) });
      setDeleting(null);
      toast.success(`Deleted “${v.name}”`);
      if (v.id === search.view) onSearchChange({});
    },
    onError: (e) => toast.error(errorMessage(e)),
  });
  const inputOf = (v: ListView, patch: Partial<ViewInput> = {}): ViewInput => ({
    name: v.name,
    kind: v.kind,
    config: v.config,
    shared: v.shared,
    is_default: v.is_default,
    ...patch,
  });

  // Virtualise the body for large pages.
  const scrollRef = useRef<HTMLDivElement>(null);
  const virtual = rows.length > 60;
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 41,
    overscan: 12,
    enabled: virtual,
  });
  const tableRows = table.getRowModel().rows;
  const items = virtual ? virtualizer.getVirtualItems() : null;
  const padTop = items && items.length ? (items[0]?.start ?? 0) : 0;
  const padBottom = items && items.length ? virtualizer.getTotalSize() - (items[items.length - 1]?.end ?? 0) : 0;

  const admin = isSystemManager(roles, user);

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title={doctype}
        subtitle={total !== undefined ? `${total.toLocaleString()} record${total === 1 ? "" : "s"}` : undefined}
        actions={
          <>
            {listButtons.map((b) => (
              <Button key={b.label} variant={b.variant} size="sm" onClick={() => b.action(selectedRows)}>
                {b.label}
              </Button>
            ))}
            {admin && doctype !== "DocType" && (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="sm">
                    <Settings2 className="size-4" /> Setup
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem onSelect={() => void navigate({ to: "/app/DocType/$doctype", params: { doctype } })}>
                    <Wrench className="size-4" /> Edit DocType
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => void navigate({ to: "/app/customize-form/$doctype", params: { doctype } })}>
                    Customize form
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => void navigate({ to: "/app/role-permission-manager/$doctype", params: { doctype } })}>
                    Permissions
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            )}
            {(can(meta.permissions, roles, user, "create") || doctype === "DocType") && !meta.is_child_table && (
              <Button
                size="sm"
                onClick={() =>
                  doctype === "DocType"
                    ? void navigate({ to: "/app/DocType/new" })
                    : void navigate({ to: "/app/$doctype/$name", params: { doctype, name: "new" } })
                }
              >
                <Plus className="size-4" /> New
              </Button>
            )}
          </>
        }
      />

      <div className="flex flex-wrap items-center gap-2 border-b px-4 py-2 md:px-6">
        <Input
          aria-label="Search"
          placeholder={`Search ${doctype}…`}
          className="h-8 w-48"
          defaultValue={search.q ?? ""}
          onKeyDown={(e) => e.key === "Enter" && set({ q: (e.target as HTMLInputElement).value || undefined, page: 1 })}
          onBlur={(e) => (e.target.value || undefined) !== search.q && set({ q: e.target.value || undefined, page: 1 })}
        />
        <FilterBar meta={meta} filters={filters} onChange={(f: Filter[]) => set({ filters: f.length ? f : undefined, page: 1 })} />
        <div className="ml-auto flex items-center gap-2">
          {viewChanged && activeView && (
            <Button
              variant="outline"
              size="sm"
              disabled={saveView.isPending}
              onClick={() =>
                activeView.editable
                  ? saveView.mutate({
                      view: activeView,
                      input: inputOf(activeView, {
                        config: {
                          ...activeView.config,
                          filters,
                          sort_field: search.sort,
                          sort_order: search.order,
                          ...(activeView.kind === "table" ? { columns: visibleCols.map((c) => c.fieldname) } : {}),
                        },
                      }),
                    })
                  : setEditing({
                      view: { ...activeView, id: "", name: `${activeView.name} (mine)`, shared: false, is_default: false, editable: true },
                      kind: activeView.kind,
                      fromCurrent: true,
                    })
              }
            >
              <Save className="size-4" /> {activeView.editable ? `Save to “${activeView.name}”` : "Save as my view"}
            </Button>
          )}
          {kind === "table" && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="outline" size="sm" aria-label="Columns">
                <Columns3 className="size-4" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="max-h-80 overflow-y-auto">
              <DropdownMenuLabel>Columns</DropdownMenuLabel>
              <DropdownMenuSeparator />
              {allColumns.map((c) => {
                const on = visibleCols.some((v) => v.fieldname === c.fieldname);
                return (
                  <DropdownMenuCheckboxItem
                    key={c.fieldname}
                    checked={on}
                    onSelect={(e) => e.preventDefault()}
                    onCheckedChange={(checked) => {
                      const cur = visibleCols.map((v) => v.fieldname);
                      set({ cols: checked ? [...cur, c.fieldname] : cur.filter((x) => x !== c.fieldname) });
                    }}
                  >
                    {fieldLabel(c)}
                  </DropdownMenuCheckboxItem>
                );
              })}
            </DropdownMenuContent>
          </DropdownMenu>
          )}
        </div>
      </div>

      {views.isSuccess && (
        <ViewBar
          meta={meta}
          views={allViews}
          activeId={activeView?.id ?? null}
          onSelect={applyView}
          onNew={(k) => setEditing({ view: null, kind: k })}
          onEdit={(v) => setEditing({ view: v, kind: v.kind })}
          onDuplicate={(v) => setEditing({ view: { ...v, id: "", name: `${v.name} (copy)`, shared: false, is_default: false, editable: true }, kind: v.kind })}
          onToggleDefault={(v) => saveView.mutate({ view: v, input: inputOf(v, { is_default: !v.is_default }) })}
          onDelete={setDeleting}
        />
      )}

      {selectedIds.length > 0 && (
        <div className="mx-4 mt-2 flex items-center gap-2 rounded-md border bg-muted/50 px-3 py-1.5 text-sm md:mx-6">
          <span className="font-medium">{selectedIds.length} selected</span>
          <Button variant="outline" size="sm" className="text-destructive" onClick={() => setConfirmDelete(true)}>
            <Trash2 className="size-4" /> Delete
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => download(`${doctype}.csv`, toCsv(fields, selectedRows))}
          >
            <Download className="size-4" /> Export CSV
          </Button>
          <Button variant="ghost" size="sm" className="ml-auto" onClick={() => setRowSelection({})}>
            Clear
          </Button>
        </div>
      )}

      {kind === "table" ? (
        <>
      {list.error && (
        <div className="px-4 pt-3 md:px-6">
          <Alert variant="destructive">
            <AlertDescription>{errorMessage(list.error)}</AlertDescription>
          </Alert>
        </div>
      )}

      <div ref={scrollRef} className="flex-1 overflow-auto px-4 py-3 md:px-6">
        <div className="rounded-lg border bg-card">
          <Table>
            <TableHeader className="sticky top-0 z-10 bg-card">
              {table.getHeaderGroups().map((hg) => (
                <TableRow key={hg.id}>
                  {hg.headers.map((h) => {
                    const sortable = !h.column.id.startsWith("__");
                    const sorted = sortField === h.column.id ? sortOrder : null;
                    return (
                      <TableHead
                        key={h.id}
                        style={{ width: h.column.columnDef.size }}
                        aria-sort={sorted ? (sorted === "asc" ? "ascending" : "descending") : undefined}
                      >
                        {sortable ? (
                          <button type="button" className="inline-flex items-center gap-1 hover:text-foreground" onClick={() => toggleSort(h.column.id)}>
                            {flexRender(h.column.columnDef.header, h.getContext())}
                            {sorted === "asc" && <ArrowUp className="size-3" />}
                            {sorted === "desc" && <ArrowDown className="size-3" />}
                          </button>
                        ) : (
                          flexRender(h.column.columnDef.header, h.getContext())
                        )}
                      </TableHead>
                    );
                  })}
                </TableRow>
              ))}
            </TableHeader>
            <TableBody>
              {list.isPending ? (
                Array.from({ length: 5 }, (_, i) => (
                  <TableRow key={i}>
                    <TableCell colSpan={columns.length}>
                      <Skeleton className="h-5 w-full" />
                    </TableCell>
                  </TableRow>
                ))
              ) : tableRows.length === 0 ? (
                <TableRow>
                  <TableCell colSpan={columns.length} className="h-32 text-center text-muted-foreground">
                    {filters.length || search.q ? "No records match these filters" : `No ${doctype} yet`}
                  </TableCell>
                </TableRow>
              ) : (
                <>
                  {padTop > 0 && (
                    <tr>
                      <td style={{ height: padTop }} colSpan={columns.length} />
                    </tr>
                  )}
                  {(items ? items.map((i) => tableRows[i.index]!) : tableRows).map((row) => (
                    <TableRow
                      key={row.id}
                      data-state={row.getIsSelected() ? "selected" : undefined}
                      className="cursor-pointer"
                      tabIndex={0}
                      onClick={() => void navigate({ to: "/app/$doctype/$name", params: { doctype, name: row.id } })}
                      onKeyDown={(e) => e.key === "Enter" && void navigate({ to: "/app/$doctype/$name", params: { doctype, name: row.id } })}
                    >
                      {row.getVisibleCells().map((cell) => (
                        <TableCell key={cell.id}>{flexRender(cell.column.columnDef.cell, cell.getContext())}</TableCell>
                      ))}
                    </TableRow>
                  ))}
                  {padBottom > 0 && (
                    <tr>
                      <td style={{ height: padBottom }} colSpan={columns.length} />
                    </tr>
                  )}
                </>
              )}
            </TableBody>
          </Table>
        </div>
      </div>

      <div className="flex items-center gap-2 border-t px-4 py-2 text-sm md:px-6">
        <span className="text-muted-foreground">Rows per page</span>
        <Select value={String(size)} onValueChange={(v) => set({ size: Number(v), page: 1 })}>
          <SelectTrigger size="sm" className="w-20" aria-label="Rows per page">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {[20, 50, 100, 500].map((n) => (
              <SelectItem key={n} value={String(n)}>
                {n}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <span className="ml-auto text-muted-foreground">
          Page {page}
          {pages !== undefined ? ` of ${pages}` : ""}
        </span>
        <Button variant="outline" size="sm" disabled={page <= 1} onClick={() => set({ page: page - 1 })}>
          Previous
        </Button>
        <Button
          variant="outline"
          size="sm"
          disabled={pages !== undefined ? page >= pages : rows.length < size}
          onClick={() => set({ page: page + 1 })}
        >
          Next
        </Button>
      </div>

        </>
      ) : (
        <ViewBody
          doctype={doctype}
          meta={meta}
          view={activeView!}
          filters={filters}
          q={search.q}
          orderBy={`${sortField} ${sortOrder}`}
          total={total}
          canWrite={can(meta.permissions, roles, user, "write")}
        />
      )}

      <AlertDialog open={confirmDelete} onOpenChange={setConfirmDelete}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {selectedIds.length} record{selectedIds.length === 1 ? "" : "s"}?</AlertDialogTitle>
            <AlertDialogDescription>Submitted documents cannot be deleted and will be skipped. This cannot be undone.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Back</AlertDialogCancel>
            <AlertDialogAction className="bg-destructive text-white hover:bg-destructive/90" onClick={() => void bulkDelete()}>
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      {editing && (
        <ViewEditor
          meta={meta}
          view={editing.view}
          kind={editing.kind}
          fromCurrent={editing.fromCurrent}
          current={{ filters, sort_field: sortField, sort_order: sortOrder, columns: visibleCols.map((c) => c.fieldname) }}
          manager={admin}
          busy={saveView.isPending}
          onClose={() => setEditing(null)}
          onSave={(input) => saveView.mutate({ view: editing.view?.id ? editing.view : null, input })}
        />
      )}

      <AlertDialog open={deleting !== null} onOpenChange={(o) => !o && setDeleting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete the view “{deleting?.name}”?</AlertDialogTitle>
            <AlertDialogDescription>
              {deleting?.shared ? "It's shared: it goes for everyone. " : ""}The records stay as they are.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Back</AlertDialogCancel>
            <AlertDialogAction className="bg-destructive text-white hover:bg-destructive/90" onClick={() => deleting && removeView.mutate(deleting)}>
              Delete view
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}


/** A board, gallery or timeline: the first 500 matching records, fetched
 * with the fields the view shows. */
function ViewBody({
  doctype,
  meta,
  view,
  filters,
  q,
  orderBy,
  total,
  canWrite,
}: {
  doctype: string;
  meta: DocTypeMeta;
  view: ListView;
  filters: Filter[];
  q: string | undefined;
  orderBy: string;
  total: number | undefined;
  canWrite: boolean;
}) {
  const navigate = useNavigate();
  const qc = useQueryClient();
  const LIMIT = 500;
  const params = { fields: viewFields(meta, view.config), filters, orderBy, limit: LIMIT, offset: 0, search: q };
  const key = listQuery(doctype, params).queryKey;
  const list = useQuery(listQuery(doctype, params));
  const rows = list.data ?? [];
  const open = (id: string) => void navigate({ to: "/app/$doctype/$name", params: { doctype, name: id } });

  const group = meta.fields.find((f) => f.fieldname === view.config.group_by);
  const canMove = canWrite && Boolean(group) && !group!.read_only;
  const move = useMutation({
    mutationFn: ({ doc, value }: { doc: Doc; value: unknown }) => api.update(doctype, String(doc.id), { [view.config.group_by!]: value }),
    // Move the card at once; put it back if the change is refused.
    onMutate: async ({ doc, value }) => {
      await qc.cancelQueries({ queryKey: key });
      const before = qc.getQueryData<Doc[]>(key);
      qc.setQueryData<Doc[]>(key, (old) => old?.map((d) => (d.id === doc.id ? { ...d, [view.config.group_by!]: value } : d)));
      return { before };
    },
    onError: (e, _v, ctx) => {
      if (ctx?.before) qc.setQueryData(key, ctx.before);
      toast.error(errorMessage(e));
    },
    onSettled: () => void qc.invalidateQueries({ queryKey: docKeys.all(doctype) }),
  });

  return (
    <div className="flex min-h-0 flex-1 flex-col px-4 py-3 md:px-6">
      {list.error && (
        <Alert variant="destructive" className="mb-3">
          <AlertDescription>{errorMessage(list.error)}</AlertDescription>
        </Alert>
      )}
      {list.isPending ? (
        <div className="flex gap-3">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-48 w-72" />
          ))}
        </div>
      ) : (
        <div className={cn("min-h-0 flex-1", view.kind === "gallery" && "overflow-y-auto")}>
          {view.kind === "board" && (
            <BoardView meta={meta} rows={rows} config={view.config} canMove={canMove} onOpen={open} onMove={(doc, value) => move.mutate({ doc, value })} />
          )}
          {view.kind === "gallery" && <GalleryView meta={meta} rows={rows} config={view.config} onOpen={open} />}
          {view.kind === "timeline" && <TimelineView meta={meta} rows={rows} config={view.config} onOpen={open} />}
          {view.kind === "gallery" && rows.length === 0 && <p className="p-6 text-sm text-muted-foreground">No records match these filters.</p>}
        </div>
      )}
      {total !== undefined && total > LIMIT && (
        <p className="pt-2 text-xs text-muted-foreground">
          Showing the first {LIMIT} of {total.toLocaleString()}. Filter the list to see the rest here.
        </p>
      )}
    </div>
  );
}
