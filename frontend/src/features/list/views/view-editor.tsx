import { useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import type { ListView, ViewConfig, ViewInput, ViewKind } from "@/lib/api/list-views";
import type { DocFieldMeta, DocTypeMeta, Filter } from "@/lib/api/types";
import { columnFields, fieldLabel } from "@/lib/meta/fields";
import { cn } from "@/lib/utils";
import { cardableFields, dateFields, defaultConfig, groupableFields, imageFields, KINDS, selectFields, unavailable } from "./kinds";

const NONE = "__none";

/** The list as it is now: what a view saves when it keeps the current
 * filters and sort. */
export interface CurrentList {
  filters: Filter[];
  sort_field: string;
  sort_order: "asc" | "desc";
  columns: string[];
}

/** Make a view, or change one: its name, type, the type's settings,
 * filters and sort, who sees it, and whether it opens by default. */
export function ViewEditor({
  meta,
  view,
  kind: initialKind,
  fromCurrent,
  current,
  manager,
  busy,
  onClose,
  onSave,
}: {
  meta: DocTypeMeta;
  /** The view being changed; none to make one. */
  view: ListView | null;
  kind: ViewKind;
  /** Start from the list's current filters and sort (saving a shared
   * view's changes as one's own). */
  fromCurrent?: boolean;
  current: CurrentList;
  manager: boolean;
  busy: boolean;
  onClose: () => void;
  onSave: (input: ViewInput) => void;
}) {
  const [name, setName] = useState(view?.name ?? "");
  const [kind, setKind] = useState<ViewKind>(view?.kind ?? initialKind);
  const [config, setConfig] = useState<ViewConfig>(() =>
    view ? { ...view.config } : { ...defaultConfig(initialKind, meta), columns: initialKind === "table" ? current.columns : undefined },
  );
  // A new view starts from the list as it is; a view being changed keeps its own.
  const [keepCurrent, setKeepCurrent] = useState(!view?.id || Boolean(fromCurrent));
  const [shared, setShared] = useState(view?.shared ?? false);
  const [isDefault, setIsDefault] = useState(view?.is_default ?? false);
  const set = (patch: Partial<ViewConfig>) => setConfig((c) => ({ ...c, ...patch }));

  function switchKind(k: ViewKind) {
    setKind(k);
    // Keep what carries over; fill in what the new type needs.
    setConfig((c) => ({ ...defaultConfig(k, meta), ...pick(c, ["filters", "sort_field", "sort_order"]), ...(k === "table" ? { columns: c.columns ?? current.columns } : {}) }));
  }

  const problem = useMemo(() => {
    if (!name.trim()) return "Give the view a name";
    if (kind === "board" && !config.group_by) return "Choose what the board's columns are";
    if (kind === "timeline" && !config.start_field) return "Choose the date the bars start on";
    return null;
  }, [name, kind, config]);

  function save() {
    const base: ViewConfig = keepCurrent
      ? { ...config, filters: current.filters, sort_field: current.sort_field, sort_order: current.sort_order }
      : config;
    const clean = Object.fromEntries(Object.entries(base).filter(([, v]) => v !== undefined && v !== "")) as ViewConfig;
    onSave({ name: name.trim(), kind, config: clean, shared, is_default: isDefault });
  }

  const sortLabel = columnFields(meta).find((f) => f.fieldname === current.sort_field);
  const currentSummary = [
    current.filters.length ? `${current.filters.length} filter${current.filters.length === 1 ? "" : "s"}` : "no filters",
    `sorted by ${sortLabel ? fieldLabel(sortLabel) : current.sort_field} ${current.sort_order === "asc" ? "↑" : "↓"}`,
  ].join(" · ");

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{view?.id ? `Edit “${view.name}”` : "New view"}</DialogTitle>
          <DialogDescription>{meta.name}</DialogDescription>
        </DialogHeader>
        <form
          className="space-y-5"
          onSubmit={(e) => {
            e.preventDefault();
            if (!problem) save();
          }}
        >
          <div className="space-y-1.5">
            <Label htmlFor="view-name">Name</Label>
            <Input id="view-name" autoFocus maxLength={140} value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. By status" />
          </div>

          <fieldset className="space-y-1.5">
            <legend className="text-sm font-medium">Type</legend>
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-4" role="radiogroup" aria-label="Type">
              {KINDS.map((k) => {
                const why = unavailable(k.kind, meta);
                return (
                  <button
                    key={k.kind}
                    type="button"
                    role="radio"
                    aria-checked={kind === k.kind}
                    disabled={Boolean(why)}
                    title={why ?? k.hint}
                    onClick={() => switchKind(k.kind)}
                    className={cn(
                      "flex flex-col items-center gap-1 rounded-md border px-2 py-2.5 text-xs disabled:cursor-not-allowed disabled:opacity-50",
                      kind === k.kind ? "border-primary bg-primary/5 text-foreground" : "text-muted-foreground hover:bg-muted",
                    )}
                  >
                    <k.icon className="size-4" />
                    {k.label}
                  </button>
                );
              })}
            </div>
            <p className="text-xs text-muted-foreground">{KINDS.find((k) => k.kind === kind)?.hint}</p>
          </fieldset>

          {kind === "table" && (
            <FieldChecklist label="Columns" fields={columnFields(meta)} value={config.columns ?? []} onChange={(columns) => set({ columns })} />
          )}

          {kind === "board" && (
            <>
              <FieldSelect
                id="view-group"
                label="Columns by"
                hint="One column per value. Drag a card to another column to change it."
                fields={groupableFields(meta)}
                extra={[{ value: "owner", label: "Created by" }]}
                value={config.group_by}
                onChange={(group_by) => set({ group_by })}
              />
              <FieldChecklist label="On each card" fields={cardableFields(meta).filter((f) => f.fieldname !== config.group_by)} value={config.card_fields ?? []} onChange={(card_fields) => set({ card_fields })} />
              <label className="flex items-center gap-2 text-sm">
                <Checkbox checked={Boolean(config.hide_empty)} onCheckedChange={(c) => set({ hide_empty: c === true })} />
                Hide columns with no cards
              </label>
            </>
          )}

          {kind === "gallery" && (
            <>
              <FieldSelect id="view-image" label="Picture" fields={imageFields(meta)} optional="No picture" value={config.image_field} onChange={(image_field) => set({ image_field })} />
              <FieldChecklist label="On each card" fields={cardableFields(meta)} value={config.card_fields ?? []} onChange={(card_fields) => set({ card_fields })} />
              <div className="space-y-1.5">
                <Label htmlFor="view-size">Card size</Label>
                <Select value={config.card_size ?? "medium"} onValueChange={(v) => set({ card_size: v as ViewConfig["card_size"] })}>
                  <SelectTrigger id="view-size" className="w-40">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="small">Small</SelectItem>
                    <SelectItem value="medium">Medium</SelectItem>
                    <SelectItem value="large">Large</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </>
          )}

          {kind === "timeline" && (
            <>
              <div className="grid gap-3 sm:grid-cols-2">
                <FieldSelect id="view-start" label="Starts on" fields={dateFields(meta)} value={config.start_field} onChange={(start_field) => set({ start_field })} />
                <FieldSelect
                  id="view-end"
                  label="Ends on"
                  fields={dateFields(meta).filter((f) => f.fieldname !== config.start_field)}
                  optional="Same day"
                  value={config.end_field}
                  onChange={(end_field) => set({ end_field })}
                />
              </div>
              <div className="grid gap-3 sm:grid-cols-2">
                <FieldSelect
                  id="view-lanes"
                  label="Lanes by"
                  fields={groupableFields(meta)}
                  extra={[{ value: "owner", label: "Created by" }]}
                  optional="No lanes"
                  value={config.group_by}
                  onChange={(group_by) => set({ group_by })}
                />
                <FieldSelect id="view-colour" label="Colour by" fields={selectFields(meta)} optional="One colour" value={config.color_by} onChange={(color_by) => set({ color_by })} />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="view-scale">Opens zoomed to</Label>
                <Select value={config.scale ?? "month"} onValueChange={(v) => set({ scale: v as ViewConfig["scale"] })}>
                  <SelectTrigger id="view-scale" className="w-40">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="week">Week</SelectItem>
                    <SelectItem value="month">Month</SelectItem>
                    <SelectItem value="quarter">Quarter</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </>
          )}

          <div className="space-y-3 rounded-md border p-3">
            <label className="flex items-start gap-2 text-sm">
              <Checkbox className="mt-0.5" checked={keepCurrent} onCheckedChange={(c) => setKeepCurrent(c === true)} />
              <span>
                {view?.id ? "Replace its filters and sort with the list's current ones" : "Use the list's current filters and sort"}
                <span className="block text-xs text-muted-foreground">{currentSummary}</span>
              </span>
            </label>
            {manager && (
              <label className="flex items-start gap-2 text-sm">
                <Switch className="mt-0.5" checked={shared} onCheckedChange={setShared} />
                <span>
                  Share with everyone
                  <span className="block text-xs text-muted-foreground">Everyone who can see {meta.name} gets this view. Off: only you.</span>
                </span>
              </label>
            )}
            <label className="flex items-start gap-2 text-sm">
              <Checkbox className="mt-0.5" checked={isDefault} onCheckedChange={(c) => setIsDefault(c === true)} />
              <span>
                Open this view first
                <span className="block text-xs text-muted-foreground">
                  {shared ? "For everyone, unless they chose their own." : "For you, when you open the list."}
                </span>
              </span>
            </label>
          </div>

          <DialogFooter>
            {problem && <p className="mr-auto self-center text-xs text-muted-foreground">{problem}</p>}
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={Boolean(problem) || busy}>
              {view?.id ? "Save" : "Create view"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function pick<T extends object>(o: T, keys: (keyof T)[]): Partial<T> {
  return Object.fromEntries(keys.filter((k) => o[k] !== undefined).map((k) => [k, o[k]])) as Partial<T>;
}

function FieldSelect({
  id,
  label,
  hint,
  fields,
  extra = [],
  optional,
  value,
  onChange,
}: {
  id: string;
  label: string;
  hint?: string;
  fields: DocFieldMeta[];
  extra?: { value: string; label: string }[];
  /** The choice for none, when none is allowed. */
  optional?: string;
  value: string | undefined;
  onChange: (v: string | undefined) => void;
}) {
  const options = [...fields.map((f) => ({ value: f.fieldname, label: fieldLabel(f) })), ...extra];
  return (
    <div className="space-y-1.5">
      <Label htmlFor={id}>{label}</Label>
      <Select value={value || (optional ? NONE : "")} onValueChange={(v) => onChange(v === NONE ? undefined : v)}>
        <SelectTrigger id={id} className="w-full">
          <SelectValue placeholder="Choose a field" />
        </SelectTrigger>
        <SelectContent>
          {optional && <SelectItem value={NONE}>{optional}</SelectItem>}
          {options.map((o) => (
            <SelectItem key={o.value} value={o.value}>
              {o.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {hint && <p className="text-xs text-muted-foreground">{hint}</p>}
      {options.length === 0 && !optional && <p className="text-xs text-destructive">There's no field of the right kind.</p>}
    </div>
  );
}

function FieldChecklist({ label, fields, value, onChange }: { label: string; fields: DocFieldMeta[]; value: string[]; onChange: (v: string[]) => void }) {
  return (
    <fieldset className="space-y-1.5">
      <legend className="text-sm font-medium">{label}</legend>
      <div className="grid max-h-44 grid-cols-2 gap-x-3 gap-y-1.5 overflow-y-auto rounded-md border p-2.5">
        {fields.map((f) => (
          <label key={f.fieldname} className="flex min-w-0 items-center gap-2 text-sm">
            <Checkbox
              checked={value.includes(f.fieldname)}
              onCheckedChange={(c) => onChange(c === true ? [...value, f.fieldname] : value.filter((x) => x !== f.fieldname))}
            />
            <span className="truncate">{fieldLabel(f)}</span>
          </label>
        ))}
        {fields.length === 0 && <p className="col-span-2 text-xs text-muted-foreground">No fields to show.</p>}
      </div>
    </fieldset>
  );
}
