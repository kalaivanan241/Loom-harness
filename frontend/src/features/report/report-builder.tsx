import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { flexRender, getCoreRowModel, useReactTable, type ColumnDef } from "@tanstack/react-table";
import { Download, Play } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { PageHeader } from "@/components/shell/page-header";
import { errorMessage } from "@/lib/api/client";
import { doctypesQuery, metaQuery } from "@/lib/api/queries";
import { api } from "@/lib/api/resource";
import type { Doc, Filter } from "@/lib/api/types";
import { columnFields, fieldLabel, NUMERIC_TYPES } from "@/lib/meta/fields";
import { formatValue } from "@/lib/meta/format";
import { FilterBar } from "@/features/list/filter-bar";
import { download, toCsv } from "@/features/list/csv";

export function ReportBuilder() {
  const doctypes = useQuery(doctypesQuery);
  const [doctype, setDoctype] = useState("");
  const meta = useQuery({ ...metaQuery(doctype), enabled: Boolean(doctype) });
  const [selected, setSelected] = useState<string[] | null>(null);
  const [filters, setFilters] = useState<Filter[]>([]);
  const [orderBy, setOrderBy] = useState("");
  const [limit, setLimit] = useState(100);
  const [rows, setRows] = useState<Doc[]>([]);
  const [error, setError] = useState("");
  const [running, setRunning] = useState(false);

  const fields = useMemo(() => (meta.data ? columnFields(meta.data) : []), [meta.data]);
  const chosen = selected ?? fields.filter((f) => f.in_list_view).map((f) => f.fieldname);
  const resultCols = ["id", ...chosen.filter((c) => c !== "id")];

  async function run() {
    setRunning(true);
    setError("");
    try {
      setRows(await api.list(doctype, { fields: resultCols, filters, orderBy: orderBy || undefined, limit }));
    } catch (e) {
      setError(errorMessage(e));
      setRows([]);
    } finally {
      setRunning(false);
    }
  }

  const columns = useMemo<ColumnDef<Doc>[]>(
    () =>
      resultCols.map((c) => {
        const f = fields.find((x) => x.fieldname === c);
        return {
          id: c,
          header: f ? fieldLabel(f) : c,
          cell: ({ row }) => (
            <span className={f && NUMERIC_TYPES.includes(f.fieldtype) ? "block text-right tabular-nums" : undefined}>
              {formatValue(row.original[c], f)}
            </span>
          ),
        };
      }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [resultCols.join(","), fields],
  );
  const table = useReactTable({ data: rows, columns, getCoreRowModel: getCoreRowModel() });

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title="Report Builder"
        subtitle="Pick a DocType, columns and filters, then run"
        actions={
          <>
            <Button variant="outline" size="sm" disabled={rows.length === 0} onClick={() => download(`${doctype}-report.csv`, toCsv(resultCols, rows))}>
              <Download className="size-4" /> CSV
            </Button>
            <Button size="sm" disabled={!doctype || running} onClick={() => void run()}>
              <Play className="size-4" /> Run
            </Button>
          </>
        }
      />
      <div className="flex-1 space-y-4 overflow-y-auto p-4 md:p-6">
        <div className="grid gap-4 md:grid-cols-[16rem_1fr]">
          <div className="space-y-3">
            <div className="space-y-1.5">
              <Label htmlFor="rb-dt">DocType</Label>
              <Select
                value={doctype}
                onValueChange={(v) => {
                  setDoctype(v);
                  setSelected(null);
                  setFilters([]);
                  setRows([]);
                  setOrderBy("");
                }}
              >
                <SelectTrigger id="rb-dt" className="w-full">
                  <SelectValue placeholder="Select a DocType" />
                </SelectTrigger>
                <SelectContent>
                  {(doctypes.data ?? []).filter((d) => d.name !== "DocType").map((d) => (
                    <SelectItem key={d.name} value={d.name}>
                      {d.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            {fields.length > 0 && (
              <fieldset className="space-y-1.5">
                <legend className="text-sm font-medium">Columns</legend>
                <div className="max-h-72 space-y-1 overflow-y-auto rounded-md border p-2">
                  {fields.map((f) => (
                    <label key={f.fieldname} className="flex items-center gap-2 text-sm">
                      <Checkbox
                        checked={chosen.includes(f.fieldname)}
                        onCheckedChange={(c) =>
                          setSelected(c === true ? [...chosen, f.fieldname] : chosen.filter((x) => x !== f.fieldname))
                        }
                      />
                      {fieldLabel(f)}
                    </label>
                  ))}
                </div>
              </fieldset>
            )}
          </div>
          <div className="space-y-3">
            {meta.data && <FilterBar meta={meta.data} filters={filters} onChange={setFilters} />}
            {meta.data && (
              <div className="flex flex-wrap items-end gap-3">
                <div className="space-y-1.5">
                  <Label htmlFor="rb-order">Order by</Label>
                  <Input id="rb-order" className="h-8 w-56" value={orderBy} onChange={(e) => setOrderBy(e.target.value)} placeholder="e.g. modified desc" />
                </div>
                <div className="space-y-1.5">
                  <Label htmlFor="rb-limit">Limit</Label>
                  <Input id="rb-limit" className="h-8 w-24" type="number" min={1} max={10000} value={limit} onChange={(e) => setLimit(Math.max(1, Number(e.target.value) || 100))} />
                </div>
              </div>
            )}
            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
            {rows.length > 0 && (
              <div className="overflow-x-auto rounded-lg border">
                <Table>
                  <TableHeader>
                    {table.getHeaderGroups().map((hg) => (
                      <TableRow key={hg.id}>
                        {hg.headers.map((h) => (
                          <TableHead key={h.id}>{flexRender(h.column.columnDef.header, h.getContext())}</TableHead>
                        ))}
                      </TableRow>
                    ))}
                  </TableHeader>
                  <TableBody>
                    {table.getRowModel().rows.map((r) => (
                      <TableRow key={r.id}>
                        {r.getVisibleCells().map((c) => (
                          <TableCell key={c.id}>{flexRender(c.column.columnDef.cell, c.getContext())}</TableCell>
                        ))}
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
            )}
            {!running && rows.length === 0 && doctype && !error && (
              <p className="py-8 text-center text-sm text-muted-foreground">Run the report to see results</p>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
