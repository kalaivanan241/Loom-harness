import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { Pencil, Plus, X } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { PageHeader } from "@/components/shell/page-header";
import { AppIcon } from "@/components/shell/icons";
import { Spinner } from "@/components/shell/spinner";
import { appsQuery, doctypesQuery, useSaveSetting, useSetting } from "@/lib/api/queries";
import type { AppInfo, DashboardWidget } from "@/lib/api/types";
import { cn } from "@/lib/utils";
import { ChartWidget, NumberWidget, ShortcutWidget } from "./widgets";

const SPAN: Record<number, string> = { 1: "md:col-span-1", 2: "md:col-span-2", 3: "md:col-span-3", 4: "md:col-span-4" };

export function AppWorkspace({ app }: { app: AppInfo }) {
  const router = useRouter();
  const key = `dashboard:${app.name}`;
  const saved = useSetting<{ widgets: DashboardWidget[] }>(key);
  const save = useSaveSetting<{ widgets: DashboardWidget[] }>(key);
  const [editMode, setEditMode] = useState(false);
  const [widgets, setWidgets] = useState<DashboardWidget[]>([]);
  const [editing, setEditing] = useState<{ index: number | null; widget: DashboardWidget } | null>(null);

  useEffect(() => {
    if (saved.isSuccess) setWidgets(saved.data?.widgets ?? app.dashboard ?? []);
  }, [saved.isSuccess, saved.data, app.dashboard]);

  const icons = (app.workspace ?? []).filter((w) => !w.display || w.display !== "sidebar");

  function done() {
    save.mutate({ widgets }, { onSuccess: () => toast.success("Dashboard saved") });
    setEditMode(false);
  }

  if (saved.isPending) return <Spinner className="h-64" />;

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title={app.title || app.name}
        breadcrumb={{ label: "Home", to: "/app" }}
        actions={
          editMode ? (
            <>
              <Button variant="outline" size="sm" onClick={() => setEditing({ index: null, widget: { type: "number", label: "", span: 1 } })}>
                <Plus className="size-4" /> Add widget
              </Button>
              <Button size="sm" onClick={done}>
                Done
              </Button>
            </>
          ) : (
            <Button variant="outline" size="sm" onClick={() => setEditMode(true)}>
              Customize
            </Button>
          )
        }
      />
      <div className="flex-1 space-y-6 overflow-y-auto p-4 md:p-6">
        {icons.length > 0 && (
          <div className="flex flex-wrap justify-center gap-6">
            {icons.map((item) => (
              <button
                key={item.route}
                type="button"
                className="group flex w-24 flex-col items-center gap-2"
                onClick={() => void router.navigate({ href: item.route })}
              >
                <span
                  className="flex size-13 items-center justify-center rounded-2xl shadow-sm transition-transform group-hover:scale-105"
                  style={{ backgroundColor: `${app.color || "#6366f1"}20`, color: app.color || "#6366f1" }}
                >
                  <AppIcon name={item.icon} className="size-6" />
                </span>
                <span className="text-center text-xs font-medium text-muted-foreground group-hover:text-foreground">{item.label}</span>
              </button>
            ))}
          </div>
        )}

        {widgets.length > 0 ? (
          <div className="grid grid-cols-1 gap-4 md:grid-cols-4">
            {widgets.map((w, i) => (
              <div
                key={`${w.label}-${i}`}
                className={cn(
                  "group relative rounded-xl border bg-card px-5 py-4 shadow-xs",
                  SPAN[w.span ?? 1],
                  editMode && "border-dashed",
                )}
              >
                {editMode && (
                  <div className="absolute top-2 right-2 flex gap-1">
                    <Button variant="ghost" size="icon" className="size-6" aria-label={`Edit ${w.label}`} onClick={() => setEditing({ index: i, widget: { ...w } })}>
                      <Pencil className="size-3" />
                    </Button>
                    <Button variant="ghost" size="icon" className="size-6" aria-label={`Remove ${w.label}`} onClick={() => setWidgets(widgets.filter((_, j) => j !== i))}>
                      <X className="size-3.5" />
                    </Button>
                  </div>
                )}
                {w.type === "number" ? <NumberWidget widget={w} /> : w.type === "shortcut" ? <ShortcutWidget widget={w} /> : <ChartWidget widget={w} />}
              </div>
            ))}
          </div>
        ) : (
          icons.length === 0 && (
            <div className="py-12 text-center">
              <p className="text-sm text-muted-foreground">No workspace configured</p>
              <Button
                variant="outline"
                size="sm"
                className="mt-2"
                onClick={() => {
                  setEditMode(true);
                  setEditing({ index: null, widget: { type: "number", label: "", span: 1 } });
                }}
              >
                Add widgets
              </Button>
            </div>
          )
        )}
      </div>

      {editing && (
        <WidgetDialog
          initial={editing.widget}
          isNew={editing.index === null}
          onClose={() => setEditing(null)}
          onSave={(w) => {
            setWidgets((ws) => (editing.index === null ? [...ws, w] : ws.map((x, j) => (j === editing.index ? w : x))));
            setEditing(null);
          }}
        />
      )}
    </div>
  );
}

function WidgetDialog({
  initial,
  isNew,
  onClose,
  onSave,
}: {
  initial: DashboardWidget;
  isNew: boolean;
  onClose: () => void;
  onSave: (w: DashboardWidget) => void;
}) {
  const [w, setW] = useState<DashboardWidget>(initial);
  const doctypes = useQuery(doctypesQuery);
  const set = (patch: Partial<DashboardWidget>) => setW((x) => ({ ...x, ...patch }));
  const pick = (id: string, label: string, value: string | undefined, options: Array<[string, string]>, onChange: (v: string) => void) => (
    <div className="space-y-1.5">
      <Label htmlFor={id}>{label}</Label>
      <Select value={value ?? ""} onValueChange={onChange}>
        <SelectTrigger id={id} className="w-full">
          <SelectValue placeholder="Select…" />
        </SelectTrigger>
        <SelectContent>
          {options.map(([v, l]) => (
            <SelectItem key={v} value={v}>
              {l}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{isNew ? "Add widget" : "Edit widget"}</DialogTitle>
        </DialogHeader>
        <div className="grid gap-3">
          {pick("w-type", "Type", w.type, [["number", "Number card"], ["shortcut", "Shortcut"], ["chart", "Chart"]], (v) => set({ type: v as DashboardWidget["type"] }))}
          <div className="space-y-1.5">
            <Label htmlFor="w-label">Label</Label>
            <Input id="w-label" value={w.label} onChange={(e) => set({ label: e.target.value })} placeholder="e.g. Active members" />
          </div>
          {w.type !== "shortcut" &&
            pick(
              "w-doctype",
              "DocType",
              w.doctype,
              (doctypes.data ?? []).filter((d) => !d.isChildTable && d.name !== "DocType").map((d) => [d.name, d.name]),
              (v) => set({ doctype: v }),
            )}
          {w.type !== "shortcut" &&
            pick("w-agg", "Value", w.aggregate ?? "count", [["count", "Count of records"], ["sum", "Sum of a field"]], (v) => set({ aggregate: v as "count" | "sum" }))}
          {w.type !== "shortcut" && w.aggregate === "sum" && (
            <div className="space-y-1.5">
              <Label htmlFor="w-vf">Field to sum</Label>
              <Input id="w-vf" value={w.value_field ?? ""} onChange={(e) => set({ value_field: e.target.value })} placeholder="e.g. amount" />
            </div>
          )}
          {w.type === "chart" && (
            <>
              <div className="space-y-1.5">
                <Label htmlFor="w-field">Group by field</Label>
                <Input id="w-field" value={w.field ?? ""} onChange={(e) => set({ field: e.target.value })} placeholder="e.g. status" />
              </div>
              {pick("w-chart", "Chart", w.chart_type ?? "bar", [["bar", "Bar"], ["line", "Line"], ["donut", "Donut"]], (v) => set({ chart_type: v as DashboardWidget["chart_type"] }))}
              {(w.chart_type ?? "bar") === "bar" &&
                pick("w-dir", "Direction", w.direction ?? "horizontal", [["horizontal", "Horizontal"], ["vertical", "Vertical"]], (v) => set({ direction: v as DashboardWidget["direction"] }))}
            </>
          )}
          {w.type === "shortcut" && (
            <div className="space-y-1.5">
              <Label htmlFor="w-route">Route</Label>
              <Input id="w-route" value={w.route ?? ""} onChange={(e) => set({ route: e.target.value })} placeholder="/app/Member/new" />
            </div>
          )}
          {pick("w-span", "Width", String(w.span ?? 1), [["1", "1 column"], ["2", "2 columns"], ["3", "3 columns"], ["4", "Full width"]], (v) => set({ span: Number(v) }))}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button disabled={!w.label.trim()} onClick={() => onSave(w)}>
            {isNew ? "Add" : "Save"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** `/app/:name` is either an app's workspace or a DocType list. */
export function useAppByName(name: string) {
  const apps = useQuery(appsQuery);
  return { isPending: apps.isPending, app: apps.data?.find((a) => a.name === name) ?? null };
}
