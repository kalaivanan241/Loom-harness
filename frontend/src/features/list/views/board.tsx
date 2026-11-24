import { useState } from "react";
import { MoreHorizontal } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { ViewConfig } from "@/lib/api/list-views";
import type { Doc, DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import { fieldLabel, isStatusField, selectOptions, statusTone } from "@/lib/meta/fields";
import { cn } from "@/lib/utils";
import { Avatar, CardBody, TONES } from "./card";

interface Column {
  /** The value cards in it have ("" for none). */
  key: string;
  label: string;
  docs: Doc[];
}

/** The group a record is in: its value of the field, as text. */
export function groupKey(field: DocFieldMeta | undefined, value: unknown): string {
  if (field?.fieldtype === "Check") return value ? "1" : "0";
  return value === null || value === undefined ? "" : String(value);
}

function columnsOf(rows: Doc[], name: string, field: DocFieldMeta | undefined, hideEmpty: boolean): Column[] {
  const byKey = new Map<string, Doc[]>();
  for (const doc of rows) {
    const k = groupKey(field, doc[name]);
    byKey.set(k, [...(byKey.get(k) ?? []), doc]);
  }
  let keys: string[];
  if (field?.fieldtype === "Select") keys = selectOptions(field);
  else if (field?.fieldtype === "Check") keys = ["0", "1"];
  else keys = [...byKey.keys()].filter((k) => k !== "").sort((a, b) => a.localeCompare(b));
  // Values a Select no longer offers still get a column.
  for (const k of byKey.keys()) if (k !== "" && !keys.includes(k)) keys.push(k);
  const none = `No ${field ? fieldLabel(field).toLowerCase() : "value"}`;
  const cols: Column[] = keys.map((key) => ({
    key,
    label: field?.fieldtype === "Check" ? (key === "1" ? "Yes" : "No") : key,
    docs: byKey.get(key) ?? [],
  }));
  if (byKey.has("") || field?.fieldtype === "Select") cols.unshift({ key: "", label: none, docs: byKey.get("") ?? [] });
  return hideEmpty ? cols.filter((c) => c.docs.length > 0) : cols;
}

/** Cards in columns, one per value of the board's field. Moving a card to
 * another column changes the field on the record. */
export function BoardView({
  meta,
  rows,
  config,
  canMove,
  onOpen,
  onMove,
}: {
  meta: DocTypeMeta;
  rows: Doc[];
  config: ViewConfig;
  /** The person may change the field (and it can be changed). */
  canMove: boolean;
  onOpen: (id: string) => void;
  onMove: (doc: Doc, value: unknown) => void;
}) {
  const name = config.group_by ?? "owner";
  const field = meta.fields.find((f) => f.fieldname === name);
  const people = name === "owner" || (field?.fieldtype === "Link" && field.options === "User");
  const columns = columnsOf(rows, name, field, Boolean(config.hide_empty));
  const cards = config.card_fields ?? [];
  const [dragging, setDragging] = useState<string | null>(null);
  const [over, setOver] = useState<string | null>(null);
  const movable = (doc: Doc) => canMove && Number(doc.docstatus ?? 0) === 0;
  const valueOf = (key: string): unknown => (field?.fieldtype === "Check" ? key === "1" : key === "" ? null : key);

  function drop(key: string) {
    const doc = rows.find((r) => String(r.id) === dragging);
    setDragging(null);
    setOver(null);
    if (doc && groupKey(field, doc[name]) !== key) onMove(doc, valueOf(key));
  }

  return (
    <div className="flex h-full min-h-0 gap-3 overflow-x-auto pb-2" role="list" aria-label={`Board by ${field ? fieldLabel(field) : "owner"}`}>
      {columns.map((col) => (
        <section
          key={col.key}
          aria-label={col.label}
          role="listitem"
          className={cn(
            "flex max-h-full w-72 shrink-0 flex-col rounded-lg bg-muted/60 transition-colors",
            over === col.key && "bg-primary/10 ring-2 ring-primary/40",
          )}
          onDragOver={(e) => {
            if (!dragging) return;
            e.preventDefault();
            setOver(col.key);
          }}
          onDragLeave={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver((o) => (o === col.key ? null : o));
          }}
          onDrop={(e) => {
            e.preventDefault();
            drop(col.key);
          }}
        >
          <header className="flex items-center gap-2 px-3 py-2.5">
            {people && col.key !== "" && <Avatar value={col.key} />}
            {field && isStatusField(field) && col.key !== "" ? (
              <Badge variant="secondary" className={TONES[statusTone(col.key)]}>
                {col.label}
              </Badge>
            ) : (
              <h3 className={cn("truncate text-sm font-semibold", col.key === "" && "font-normal text-muted-foreground")}>{col.label}</h3>
            )}
            <span className="ml-auto rounded bg-background px-1.5 text-xs text-muted-foreground tabular-nums">{col.docs.length}</span>
          </header>
          <div className="min-h-16 flex-1 space-y-2 overflow-y-auto px-2 pb-2">
            {col.docs.map((doc) => {
              const id = String(doc.id);
              return (
                <article
                  key={id}
                  draggable={movable(doc)}
                  onDragStart={(e) => {
                    e.dataTransfer.effectAllowed = "move";
                    e.dataTransfer.setData("text/plain", id);
                    setDragging(id);
                  }}
                  onDragEnd={() => {
                    setDragging(null);
                    setOver(null);
                  }}
                  className={cn(
                    "group relative rounded-md border bg-card p-3 shadow-xs hover:border-primary/40",
                    movable(doc) && "cursor-grab active:cursor-grabbing",
                    dragging === id && "opacity-50",
                  )}
                  data-testid="board-card"
                >
                  <button type="button" className="block w-full text-left focus-visible:outline-none" onClick={() => onOpen(id)}>
                    <CardBody meta={meta} doc={doc} fields={cards.filter((c) => c !== name)} />
                    <span className="absolute inset-0 rounded-md group-has-[button:focus-visible]:ring-2 group-has-[button:focus-visible]:ring-ring" />
                  </button>
                  {movable(doc) && (
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <Button
                          variant="ghost"
                          size="icon"
                          className="absolute top-1.5 right-1.5 size-6 opacity-0 group-hover:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100"
                          aria-label={`Move ${id}`}
                        >
                          <MoreHorizontal className="size-3.5" />
                        </Button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end">
                        <DropdownMenuLabel>Move to</DropdownMenuLabel>
                        <DropdownMenuSeparator />
                        {columns
                          .filter((c) => c.key !== col.key)
                          .map((c) => (
                            <DropdownMenuItem key={c.key} onSelect={() => onMove(doc, valueOf(c.key))}>
                              {c.label}
                            </DropdownMenuItem>
                          ))}
                      </DropdownMenuContent>
                    </DropdownMenu>
                  )}
                </article>
              );
            })}
          </div>
        </section>
      ))}
      {columns.length === 0 && <p className="p-6 text-sm text-muted-foreground">No records match these filters.</p>}
    </div>
  );
}
