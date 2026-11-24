import { useEffect, useMemo, useRef, useState } from "react";
import type { ViewConfig } from "@/lib/api/list-views";
import type { Doc, DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import { fieldLabel, isStatusField, statusTone, titleOf } from "@/lib/meta/fields";
import { cn } from "@/lib/utils";
import { Avatar, hueOf } from "./card";
import { groupKey } from "./board";

const DAY = 86_400_000;
const LABEL = 220;
const ROW = 36;
/** Pixels per day at each zoom. */
const SCALES = { week: 44, month: 16, quarter: 6 } as const;
type Scale = keyof typeof SCALES;

const BARS: Record<string, string> = {
  green: "bg-emerald-600",
  blue: "bg-blue-600",
  red: "bg-red-600",
  amber: "bg-amber-500",
  gray: "bg-slate-500",
};

/** A Date or Datetime value as a day number (days since 1970, UTC). */
export function dayOf(value: unknown): number | null {
  if (typeof value !== "string" || value.length < 10) return null;
  const t = Date.UTC(Number(value.slice(0, 4)), Number(value.slice(5, 7)) - 1, Number(value.slice(8, 10)));
  return Number.isNaN(t) ? null : Math.floor(t / DAY);
}

const dateOf = (day: number) => new Date(day * DAY);
const todayDay = () => {
  const n = new Date();
  return Math.floor(Date.UTC(n.getFullYear(), n.getMonth(), n.getDate()) / DAY);
};

interface Bar {
  doc: Doc;
  start: number;
  end: number;
}

/** Records as bars along their dates, in lanes when the view groups them. */
export function TimelineView({ meta, rows, config, onOpen }: { meta: DocTypeMeta; rows: Doc[]; config: ViewConfig; onOpen: (id: string) => void }) {
  const [scale, setScale] = useState<Scale>(config.scale ?? "month");
  const ppd = SCALES[scale];
  const byName = new Map(meta.fields.map((f) => [f.fieldname, f] as const));
  const startField = byName.get(config.start_field ?? "");
  const group = config.group_by ? byName.get(config.group_by) : undefined;
  const people = config.group_by === "owner" || (group?.fieldtype === "Link" && group.options === "User");
  const colorField = config.color_by ? byName.get(config.color_by) : undefined;

  const { bars, undated } = useMemo(() => {
    const bars: Bar[] = [];
    let undated = 0;
    for (const doc of rows) {
      const start = dayOf(doc[config.start_field ?? ""]);
      if (start === null) {
        undated++;
        continue;
      }
      const end = dayOf(config.end_field ? doc[config.end_field] : null);
      bars.push({ doc, start, end: end !== null && end >= start ? end : start });
    }
    bars.sort((a, b) => a.start - b.start || a.end - b.end);
    return { bars, undated };
  }, [rows, config.start_field, config.end_field]);

  const today = todayDay();
  const pad = scale === "week" ? 7 : scale === "month" ? 14 : 30;
  const first = Math.min(today, ...bars.map((b) => b.start)) - pad;
  const last = Math.max(today, ...bars.map((b) => b.end)) + pad * 2;
  const days = Math.min(last - first + 1, 366 * 3);
  const width = days * ppd;

  const lanes = useMemo(() => {
    if (!config.group_by) return [{ key: "", label: "", bars }];
    const map = new Map<string, Bar[]>();
    for (const b of bars) {
      const k = groupKey(group, b.doc[config.group_by]);
      map.set(k, [...(map.get(k) ?? []), b]);
    }
    return [...map.entries()]
      .sort(([a], [b]) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)))
      .map(([key, bars]) => ({
        key,
        label: key === "" ? `No ${group ? fieldLabel(group).toLowerCase() : "value"}` : group?.fieldtype === "Check" ? (key === "1" ? "Yes" : "No") : key,
        bars,
      }));
  }, [bars, config.group_by, group]);

  // Open on today.
  const scroller = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = scroller.current;
    if (el) el.scrollLeft = Math.max(0, (today - first) * ppd - el.clientWidth / 3);
  }, [scale, first, ppd, today]);

  const months: { day: number; label: string }[] = [];
  const ticks: { day: number; label: string; strong: boolean }[] = [];
  for (let d = first; d < first + days; d++) {
    const date = dateOf(d);
    if (date.getUTCDate() === 1 || d === first) {
      months.push({ day: d, label: date.toLocaleDateString(undefined, { month: "short", year: "numeric", timeZone: "UTC" }) });
    }
    const monday = date.getUTCDay() === 1;
    if (scale === "week") ticks.push({ day: d, label: `${"SMTWTFS"[date.getUTCDay()]} ${date.getUTCDate()}`, strong: monday });
    else if (scale === "month" && monday) ticks.push({ day: d, label: String(date.getUTCDate()), strong: true });
  }

  const color = (doc: Doc): string => {
    if (!colorField) return "bg-primary";
    const v = doc[colorField.fieldname];
    if (v === null || v === undefined || v === "") return "bg-slate-400";
    return isStatusField(colorField) ? BARS[statusTone(v)]! : hueOf(String(v));
  };
  const label = (f: DocFieldMeta | undefined) => (f ? fieldLabel(f) : "");

  return (
    <div className="flex h-full min-h-0 flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <div className="flex rounded-md border p-0.5" role="group" aria-label="Zoom">
          {(Object.keys(SCALES) as Scale[]).map((s) => (
            <button
              key={s}
              type="button"
              aria-pressed={scale === s}
              onClick={() => setScale(s)}
              className={cn("rounded px-2 py-0.5 capitalize", scale === s ? "bg-muted font-medium text-foreground" : "hover:text-foreground")}
            >
              {s}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="rounded-md border px-2 py-1 hover:text-foreground"
          onClick={() => scroller.current?.scrollTo({ left: Math.max(0, (today - first) * ppd - (scroller.current?.clientWidth ?? 0) / 3), behavior: "smooth" })}
        >
          Today
        </button>
        <span>
          {label(startField)}
          {config.end_field ? ` → ${label(byName.get(config.end_field))}` : ""}
        </span>
        {undated > 0 && (
          <span className="ml-auto">
            {undated === 1 ? "1 record has" : `${undated} records have`} no {label(startField) || "date"}, so {undated === 1 ? "it isn't" : "they aren't"} shown
          </span>
        )}
      </div>

      <div ref={scroller} className="relative min-h-0 flex-1 overflow-auto rounded-lg border bg-card" data-testid="timeline">
        <div style={{ width: LABEL + width }} className="relative">
          {/* Header: months, then days or weeks. */}
          <div className="sticky top-0 z-20 flex border-b bg-card">
            <div style={{ width: LABEL }} className="sticky left-0 z-10 shrink-0 border-r bg-card px-3 py-2 text-xs font-medium text-muted-foreground">
              {group ? label(group) : titleLabel(meta)}
            </div>
            <div className="relative h-11" style={{ width }}>
              {months.map((m) => (
                <span key={m.day} className="absolute top-1 border-l pl-1.5 text-xs font-medium whitespace-nowrap" style={{ left: (m.day - first) * ppd }}>
                  {m.label}
                </span>
              ))}
              {ticks.map((t) => (
                <span
                  key={t.day}
                  className={cn("absolute bottom-1 pl-1 text-[10px] whitespace-nowrap tabular-nums", t.strong ? "text-foreground" : "text-muted-foreground")}
                  style={{ left: (t.day - first) * ppd }}
                >
                  {t.label}
                </span>
              ))}
            </div>
          </div>

          {/* Lines at each month, and today. */}
          <div className="pointer-events-none absolute inset-y-0 z-0" style={{ left: LABEL, width }} aria-hidden>
            {months.map((m) => (
              <span key={m.day} className="absolute inset-y-0 border-l border-border/70" style={{ left: (m.day - first) * ppd }} />
            ))}
            <span className="absolute inset-y-0 w-0.5 bg-red-500/70" style={{ left: (today - first) * ppd + ppd / 2 }} title="Today" />
          </div>

          {lanes.map((lane) => (
            <section key={lane.key} aria-label={lane.label || "Records"}>
              {lane.label && (
                <div className="sticky left-0 z-10 flex h-8 items-center gap-2 border-b bg-muted/60 px-3 text-xs font-semibold" style={{ width: LABEL }}>
                  {people && lane.key !== "" && <Avatar value={lane.key} className="size-5" />}
                  <span className="truncate">{lane.label}</span>
                  <span className="ml-auto font-normal text-muted-foreground tabular-nums">{lane.bars.length}</span>
                </div>
              )}
              {lane.bars.map((b) => {
                const id = String(b.doc.id);
                const title = titleOf(meta, b.doc);
                const left = (b.start - first) * ppd;
                const w = Math.max(ppd, (b.end - b.start + 1) * ppd);
                const when = `${dateOf(b.start).toISOString().slice(0, 10)}${b.end !== b.start ? ` → ${dateOf(b.end).toISOString().slice(0, 10)}` : ""}`;
                return (
                  <div key={id} className="relative flex border-b border-border/50 hover:bg-muted/30" style={{ height: ROW }}>
                    <button
                      type="button"
                      onClick={() => onOpen(id)}
                      style={{ width: LABEL }}
                      className="sticky left-0 z-10 shrink-0 truncate border-r bg-card px-3 text-left text-sm hover:text-primary"
                    >
                      {title}
                    </button>
                    <button
                      type="button"
                      onClick={() => onOpen(id)}
                      title={`${title} · ${when}`}
                      aria-label={`${title}, ${when}`}
                      className={cn(
                        "absolute top-1.5 z-[1] flex h-6 items-center overflow-hidden rounded-md px-2 text-xs font-medium whitespace-nowrap text-white shadow-xs hover:brightness-110 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                        color(b.doc),
                      )}
                      style={{ left: LABEL + left, width: w }}
                      data-testid="timeline-bar"
                    >
                      {w > 60 ? title : ""}
                    </button>
                  </div>
                );
              })}
            </section>
          ))}
          {bars.length === 0 && <p className="sticky left-0 p-6 text-sm text-muted-foreground">No records with a {label(startField).toLowerCase() || "date"} match these filters.</p>}
        </div>
      </div>
    </div>
  );
}

function titleLabel(meta: DocTypeMeta): string {
  const f = meta.fields.find((x) => x.fieldname === meta.title_field);
  return f ? fieldLabel(f) : meta.name;
}
