import { useState } from "react";
import { Filter as FilterIcon, Plus, X } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { DocFieldMeta, DocTypeMeta, Filter, FilterOperator } from "@/lib/api/types";
import { columnFields, DATE_TYPES, fieldLabel, NUMERIC_TYPES, selectOptions } from "@/lib/meta/fields";
import { OPERATOR_LABELS } from "./search";

function operatorsFor(f?: DocFieldMeta): FilterOperator[] {
  if (!f) return ["=", "!="];
  if (NUMERIC_TYPES.includes(f.fieldtype) || DATE_TYPES.includes(f.fieldtype)) {
    return ["=", "!=", ">", "<", ">=", "<=", "between", "is", "is not"];
  }
  if (f.fieldtype === "Check") return ["="];
  if (f.fieldtype === "Select" || f.fieldtype === "Link") return ["=", "!=", "in", "not in", "is", "is not"];
  return ["like", "not like", "=", "!=", "is", "is not"];
}

const STANDARD = [
  { fieldname: "id", label: "ID", fieldtype: "Data" },
  { fieldname: "owner", label: "Created by", fieldtype: "Data" },
  { fieldname: "creation", label: "Created on", fieldtype: "Datetime" },
  { fieldname: "modified", label: "Last modified", fieldtype: "Datetime" },
  { fieldname: "docstatus", label: "Status (0 draft, 1 submitted, 2 cancelled)", fieldtype: "Int" },
] as unknown as DocFieldMeta[];

export function filterableFields(meta: DocTypeMeta): DocFieldMeta[] {
  return [...STANDARD, ...columnFields(meta)];
}

function displayValue(op: FilterOperator, v: unknown): string {
  if (op === "is" || op === "is not") return "";
  if (Array.isArray(v)) return v.join(op === "between" ? " – " : ", ");
  return String(v ?? "").replace(/^%|%$/g, "");
}

/** Standard filters inline + any filter via the popover; edits the URL. */
export function FilterBar({
  meta,
  filters,
  onChange,
}: {
  meta: DocTypeMeta;
  filters: Filter[];
  onChange: (filters: Filter[]) => void;
}) {
  const fields = filterableFields(meta);
  const standard = columnFields(meta).filter((f) => f.in_standard_filter);
  const [draft, setDraft] = useState<{ field: string; op: FilterOperator; value: string; value2: string }>({
    field: fields[5]?.fieldname ?? "id",
    op: "like",
    value: "",
    value2: "",
  });
  const draftField = fields.find((f) => f.fieldname === draft.field);

  const setStandard = (f: DocFieldMeta, value: string) => {
    const rest = filters.filter((x) => !(x[0] === f.fieldname && (x[1] === "=" || x[1] === "like")));
    if (!value) return onChange(rest);
    const exact = ["Select", "Link", "Check", "Date", "Int", "Float", "Currency"].includes(f.fieldtype);
    onChange([...rest, exact ? [f.fieldname, "=", value] : [f.fieldname, "like", `%${value}%`]]);
  };
  const standardValue = (f: DocFieldMeta) => {
    const x = filters.find((y) => y[0] === f.fieldname && (y[1] === "=" || y[1] === "like"));
    return x ? String(x[2] ?? "").replace(/^%|%$/g, "") : "";
  };

  function addDraft() {
    let value: unknown = draft.value;
    if (draft.op === "like" || draft.op === "not like") value = draft.value.includes("%") ? draft.value : `%${draft.value}%`;
    if (draft.op === "in" || draft.op === "not in") value = draft.value.split(",").map((s) => s.trim()).filter(Boolean);
    if (draft.op === "between") value = [draft.value, draft.value2];
    if (draft.op === "is" || draft.op === "is not") value = null;
    if (draftField?.fieldtype === "Check") value = draft.value === "1" || draft.value === "true";
    onChange([...filters, [draft.field, draft.op, value]]);
    setDraft({ ...draft, value: "", value2: "" });
  }

  return (
    <div className="flex flex-wrap items-center gap-2">
      {standard.map((f) =>
        f.fieldtype === "Select" ? (
          <Select key={f.fieldname} value={standardValue(f) || "__all__"} onValueChange={(v) => setStandard(f, v === "__all__" ? "" : v)}>
            <SelectTrigger size="sm" className="w-40" aria-label={fieldLabel(f)}>
              <SelectValue placeholder={fieldLabel(f)} />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="__all__">All {fieldLabel(f)}</SelectItem>
              {selectOptions(f).map((o) => (
                <SelectItem key={o} value={o}>
                  {o}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : (
          <Input
            key={f.fieldname}
            aria-label={fieldLabel(f)}
            placeholder={fieldLabel(f)}
            className="h-8 w-40"
            type={f.fieldtype === "Date" ? "date" : "text"}
            defaultValue={standardValue(f)}
            onKeyDown={(e) => e.key === "Enter" && setStandard(f, (e.target as HTMLInputElement).value)}
            onBlur={(e) => setStandard(f, e.target.value)}
          />
        ),
      )}

      <Popover>
        <PopoverTrigger asChild>
          <Button variant="outline" size="sm">
            <FilterIcon className="size-4" /> Filter
            {filters.length > 0 && <Badge variant="secondary">{filters.length}</Badge>}
          </Button>
        </PopoverTrigger>
        <PopoverContent align="start" className="w-[min(92vw,28rem)] space-y-3">
          {filters.length > 0 && (
            <ul className="space-y-1">
              {filters.map((f, i) => (
                <li key={i} className="flex items-center gap-2 text-sm">
                  <span className="font-medium">{fieldLabel(fields.find((x) => x.fieldname === f[0]) ?? { fieldname: f[0], label: null })}</span>
                  <span className="text-muted-foreground">{OPERATOR_LABELS[f[1]]}</span>
                  <span className="truncate">{displayValue(f[1], f[2])}</span>
                  <Button variant="ghost" size="icon" className="ml-auto size-6" aria-label="Remove filter" onClick={() => onChange(filters.filter((_, j) => j !== i))}>
                    <X className="size-3.5" />
                  </Button>
                </li>
              ))}
            </ul>
          )}
          <div className="grid grid-cols-2 gap-2">
            <Select
              value={draft.field}
              onValueChange={(field) => {
                const f = fields.find((x) => x.fieldname === field);
                setDraft({ field, op: operatorsFor(f)[0] ?? "=", value: "", value2: "" });
              }}
            >
              <SelectTrigger size="sm" aria-label="Field">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {fields.map((f) => (
                  <SelectItem key={f.fieldname} value={f.fieldname}>
                    {fieldLabel(f)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Select value={draft.op} onValueChange={(op) => setDraft({ ...draft, op: op as FilterOperator })}>
              <SelectTrigger size="sm" aria-label="Condition">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {operatorsFor(draftField).map((op) => (
                  <SelectItem key={op} value={op}>
                    {OPERATOR_LABELS[op]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {draft.op !== "is" && draft.op !== "is not" && (
              <Input
                className="col-span-2 h-8"
                aria-label="Value"
                placeholder={draft.op === "in" || draft.op === "not in" ? "Comma-separated values" : "Value"}
                type={draftField?.fieldtype === "Date" ? "date" : "text"}
                value={draft.value}
                onChange={(e) => setDraft({ ...draft, value: e.target.value })}
                onKeyDown={(e) => e.key === "Enter" && draft.op !== "between" && addDraft()}
              />
            )}
            {draft.op === "between" && (
              <Input
                className="col-span-2 h-8"
                aria-label="Upper value"
                placeholder="and"
                type={draftField?.fieldtype === "Date" ? "date" : "text"}
                value={draft.value2}
                onChange={(e) => setDraft({ ...draft, value2: e.target.value })}
              />
            )}
          </div>
          <div className="flex justify-between">
            <Button variant="ghost" size="sm" disabled={filters.length === 0} onClick={() => onChange([])}>
              Clear all
            </Button>
            <Button size="sm" onClick={addDraft} disabled={!["is", "is not"].includes(draft.op) && !draft.value}>
              <Plus className="size-4" /> Add filter
            </Button>
          </div>
        </PopoverContent>
      </Popover>
    </div>
  );
}
