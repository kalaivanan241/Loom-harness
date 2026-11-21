import { useMemo, useState, type KeyboardEvent } from "react";
import { flexRender, getCoreRowModel, useReactTable, type ColumnDef } from "@tanstack/react-table";
import { GripVertical, Pencil, Plus, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import type { DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import { columnFields, fieldLabel } from "@/lib/meta/fields";
import { newDoc } from "@/lib/meta/defaults";
import { cn } from "@/lib/utils";

type Row = Record<string, unknown>;

export interface ChildTableGridProps {
  field: DocFieldMeta;
  childMeta: DocTypeMeta;
  rows: Row[];
  readOnly: boolean;
  onAdd: (row: Row) => void;
  onRemove: (indexes: number[]) => void;
  onMove: (from: number, to: number) => void;
  /** Render the editor for one cell (a TanStack Form field). */
  renderCell: (rowIndex: number, column: DocFieldMeta, compact: boolean) => React.ReactNode;
  error?: string;
}

/** Visible columns: the child's `in_list_view` fields, else the first five. */
export function gridColumns(childMeta: DocTypeMeta): DocFieldMeta[] {
  const fields = columnFields(childMeta);
  const marked = fields.filter((f) => f.in_list_view);
  return marked.length > 0 ? marked : fields.slice(0, 5);
}

/** Editable grid for a Table field. Arrow keys / Enter move between cells;
 * the pencil opens every field of the row in a dialog. */
export function ChildTableGrid({
  field,
  childMeta,
  rows,
  readOnly,
  onAdd,
  onRemove,
  onMove,
  renderCell,
  error,
}: ChildTableGridProps) {
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [editing, setEditing] = useState<number | null>(null);
  const [dragFrom, setDragFrom] = useState<number | null>(null);
  const cols = useMemo(() => gridColumns(childMeta), [childMeta]);

  const columns = useMemo<ColumnDef<Row>[]>(() => {
    const defs: ColumnDef<Row>[] = [];
    if (!readOnly) {
      defs.push({
        id: "__select",
        header: () => (
          <Checkbox
            aria-label="Select all rows"
            checked={rows.length > 0 && selected.size === rows.length}
            onCheckedChange={(c) => setSelected(c === true ? new Set(rows.map((_, i) => i)) : new Set())}
          />
        ),
        cell: ({ row }) => (
          <div className="flex items-center gap-1">
            <GripVertical className="size-3.5 cursor-grab text-muted-foreground" aria-hidden />
            <Checkbox
              aria-label={`Select row ${row.index + 1}`}
              checked={selected.has(row.index)}
              onCheckedChange={(c) =>
                setSelected((s) => {
                  const n = new Set(s);
                  if (c === true) n.add(row.index);
                  else n.delete(row.index);
                  return n;
                })
              }
            />
          </div>
        ),
        size: 48,
      });
    }
    defs.push({ id: "__idx", header: "#", cell: ({ row }) => <span className="text-muted-foreground tabular-nums">{row.index + 1}</span>, size: 36 });
    for (const c of cols) {
      defs.push({
        id: c.fieldname,
        header: () => (
          <span>
            {fieldLabel(c)}
            {c.reqd && <span className="text-destructive"> *</span>}
          </span>
        ),
        cell: ({ row }) => renderCell(row.index, c, true),
      });
    }
    defs.push({
      id: "__edit",
      header: "",
      cell: ({ row }) => (
        <Button type="button" variant="ghost" size="icon" className="size-7" aria-label={`Edit row ${row.index + 1}`} onClick={() => setEditing(row.index)}>
          <Pencil className="size-3.5" />
        </Button>
      ),
      size: 40,
    });
    return defs;
  }, [cols, readOnly, rows, selected, renderCell]);

  const table = useReactTable({ data: rows, columns, getCoreRowModel: getCoreRowModel() });

  function onKeyDown(e: KeyboardEvent<HTMLDivElement>) {
    const cell = (e.target as HTMLElement).closest<HTMLElement>("[data-cell]");
    if (!cell) return;
    const [r, c] = (cell.dataset.cell ?? "0:0").split(":").map(Number) as [number, number];
    let target: [number, number] | null = null;
    const inText = (e.target as HTMLElement).tagName === "INPUT" || (e.target as HTMLElement).tagName === "TEXTAREA";
    if (e.key === "ArrowDown" || (e.key === "Enter" && !e.shiftKey && inText)) target = [r + 1, c];
    else if (e.key === "ArrowUp") target = [r - 1, c];
    else if (e.key === "ArrowRight" && e.altKey) target = [r, c + 1];
    else if (e.key === "ArrowLeft" && e.altKey) target = [r, c - 1];
    if (!target) return;
    const next = e.currentTarget.querySelector<HTMLElement>(`[data-cell="${target[0]}:${target[1]}"]`);
    const focusable = next?.querySelector<HTMLElement>("input, textarea, button, [tabindex]");
    if (focusable) {
      e.preventDefault();
      focusable.focus();
    }
  }

  return (
    <div className="space-y-2">
      <div className="overflow-x-auto rounded-md border" onKeyDown={onKeyDown}>
        <Table>
          <TableHeader>
            {table.getHeaderGroups().map((hg) => (
              <TableRow key={hg.id}>
                {hg.headers.map((h) => (
                  <TableHead key={h.id} style={{ width: h.column.columnDef.size }} className="h-9 text-xs">
                    {flexRender(h.column.columnDef.header, h.getContext())}
                  </TableHead>
                ))}
              </TableRow>
            ))}
          </TableHeader>
          <TableBody>
            {table.getRowModel().rows.length === 0 ? (
              <TableRow>
                <TableCell colSpan={columns.length} className="h-14 text-center text-sm text-muted-foreground">
                  No rows
                </TableCell>
              </TableRow>
            ) : (
              table.getRowModel().rows.map((row) => (
                <TableRow
                  key={String(row.original.id ?? `new-${row.index}`)}
                  draggable={!readOnly}
                  onDragStart={() => setDragFrom(row.index)}
                  onDragOver={(e) => e.preventDefault()}
                  onDrop={() => {
                    if (dragFrom !== null && dragFrom !== row.index) onMove(dragFrom, row.index);
                    setDragFrom(null);
                  }}
                  className={cn(dragFrom === row.index && "opacity-50")}
                >
                  {row.getVisibleCells().map((cell, ci) => (
                    <TableCell key={cell.id} className="p-1" data-cell={`${row.index}:${ci}`}>
                      {flexRender(cell.column.columnDef.cell, cell.getContext())}
                    </TableCell>
                  ))}
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      </div>
      {error && <p className="text-sm text-destructive">{error}</p>}
      {!readOnly && (
        <div className="flex items-center gap-2">
          <Button type="button" variant="outline" size="sm" onClick={() => onAdd({ ...newDoc(childMeta) })}>
            <Plus className="size-4" /> Add row
          </Button>
          {selected.size > 0 && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="text-destructive"
              onClick={() => {
                onRemove([...selected].sort((a, b) => b - a));
                setSelected(new Set());
              }}
            >
              <Trash2 className="size-4" /> Delete {selected.size}
            </Button>
          )}
        </div>
      )}
      <Dialog open={editing !== null} onOpenChange={(o) => !o && setEditing(null)}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>
              {fieldLabel(field)} — row {editing !== null ? editing + 1 : ""}
            </DialogTitle>
          </DialogHeader>
          {editing !== null && (
            <div className="grid gap-4 sm:grid-cols-2">
              {columnFields(childMeta).map((c) => (
                <div key={c.fieldname} className={cn(["Text", "LongText", "Code", "JSON"].includes(c.fieldtype) && "sm:col-span-2")}>
                  {renderCell(editing, c, false)}
                </div>
              ))}
            </div>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}
