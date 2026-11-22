import { useMemo, useState } from "react";
import { Area, AreaChart, Bar, BarChart, CartesianGrid, Rectangle, ResponsiveContainer, Tooltip, XAxis, YAxis, type TooltipContentProps } from "recharts";

type BarShapeProps = React.ComponentProps<typeof Rectangle> & { payload?: { errors?: number } };
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { compact, type Usage, type UsagePoint } from "./api";

const GRID = "var(--border)";
const AXIS = { fontSize: 11, stroke: "var(--muted-foreground)", tickLine: false, axisLine: false } as const;

/** Empty buckets are zeros, so a quiet hour shows as one. */
function fill(usage: Usage): (UsagePoint & { ok: number })[] {
  const step = usage.bucket === "minute" ? 60_000 : 3_600_000;
  const end = Math.floor(Date.now() / step) * step;
  const start = end - usage.hours * 3_600_000 + step;
  const byTime = new Map(usage.data.map((p) => [Math.floor(new Date(p.t).getTime() / step) * step, p]));
  const out = [];
  for (let t = start; t <= end; t += step) {
    const p = byTime.get(t);
    const zero = { invocations: 0, errors: 0, cpu_ms: 0, host_calls: 0, http_calls: 0, llm_tokens: 0, peak_memory: 0 };
    const point = { ...zero, ...p, t: new Date(t).toISOString() };
    out.push({ ...point, ok: point.invocations - point.errors });
  }
  return out;
}

function timeLabel(iso: string, bucket: Usage["bucket"], long = false): string {
  const d = new Date(iso);
  const opts: Intl.DateTimeFormatOptions =
    bucket === "minute" || !long ? { hour: "2-digit", minute: "2-digit" } : { weekday: "short", hour: "2-digit", minute: "2-digit" };
  if (bucket === "hour" && !long) return d.toLocaleDateString(undefined, { weekday: "short" }) + " " + d.getHours() + "h";
  return d.toLocaleString(undefined, opts);
}

function Tip({ active, payload, label, bucket, rows }: TooltipContentProps<number, string> & { bucket: Usage["bucket"]; rows: { key: string; name: string; color: string }[] }) {
  if (!active || !payload?.length) return null;
  const point = (payload[0]?.payload ?? {}) as Record<string, number | undefined>;
  return (
    <div className="rounded-md border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-md">
      <div className="mb-1 font-medium">{timeLabel(String(label), bucket, true)}</div>
      {rows.map((r) => (
        <div key={r.key} className="flex items-center gap-2">
          <span className="size-2 rounded-full" style={{ background: r.color }} aria-hidden />
          <span className="text-muted-foreground">{r.name}</span>
          <span className="ml-auto pl-4 font-medium tabular-nums">{(point[r.key] ?? 0).toLocaleString()}</span>
        </div>
      ))}
    </div>
  );
}

const ACTIVITY = [
  { key: "ok", name: "Succeeded", color: "var(--chart-1)" },
  { key: "errors", name: "Failed", color: "var(--chart-error)" },
];

/** Calls by time bucket: succeeded and failed, stacked. */
export function ActivityChart({ usage }: { usage: Usage }) {
  const data = useMemo(() => fill(usage), [usage]);
  return (
    <figure className="flex flex-col gap-2">
      <figcaption className="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm">
        <span className="font-medium">Calls</span>
        <span className="text-muted-foreground">per {usage.bucket}</span>
        <span className="ml-auto flex items-center gap-4 text-xs text-muted-foreground" aria-label="Legend">
          {ACTIVITY.map((s) => (
            <span key={s.key} className="flex items-center gap-1.5">
              <span className="size-2.5 rounded-sm" style={{ background: s.color }} aria-hidden />
              {s.name}
            </span>
          ))}
        </span>
      </figcaption>
      <div className="h-48">
        <ResponsiveContainer width="100%" height="100%">
          <BarChart data={data} barCategoryGap={1} margin={{ top: 4, right: 4, bottom: 0, left: 0 }}>
            <CartesianGrid stroke={GRID} vertical={false} />
            <XAxis dataKey="t" {...AXIS} minTickGap={48} tickFormatter={(t: string) => timeLabel(t, usage.bucket)} />
            <YAxis {...AXIS} width={36} allowDecimals={false} tickFormatter={compact} />
            <Tooltip cursor={{ fill: "var(--muted)", opacity: 0.6 }} content={(p) => <Tip {...(p as TooltipContentProps<number, string>)} bucket={usage.bucket} rows={ACTIVITY} />} />
            <Bar
              dataKey="ok"
              stackId="calls"
              fill="var(--chart-1)"
              maxBarSize={24}
              stroke="var(--card)"
              strokeWidth={1}
              isAnimationActive={false}
              // The top segment carries the rounded end: this one when nothing failed.
              shape={(props: BarShapeProps) => <Rectangle {...props} radius={props.payload?.errors ? 0 : [4, 4, 0, 0]} />}
            />
            <Bar dataKey="errors" stackId="calls" fill="var(--chart-error)" maxBarSize={24} radius={[4, 4, 0, 0]} stroke="var(--card)" strokeWidth={1} isAnimationActive={false} />
          </BarChart>
        </ResponsiveContainer>
      </div>
    </figure>
  );
}

const SMALL = [
  { key: "cpu_ms", title: "CPU time", unit: "ms" },
  { key: "http_calls", title: "HTTP calls", unit: "" },
  { key: "llm_tokens", title: "LLM tokens", unit: "" },
] as const;

/** One small chart per measure: they are on different scales. */
export function ResourceCharts({ usage }: { usage: Usage }) {
  const data = useMemo(() => fill(usage), [usage]);
  return (
    <div className="grid gap-4 md:grid-cols-3">
      {SMALL.map((m) => (
        <figure key={m.key} className="flex flex-col gap-1">
          <figcaption className="text-sm font-medium">
            {m.title}
            {m.unit && <span className="font-normal text-muted-foreground"> ({m.unit})</span>}
          </figcaption>
          <div className="h-28">
            <ResponsiveContainer width="100%" height="100%">
              <AreaChart data={data} margin={{ top: 4, right: 4, bottom: 0, left: 0 }}>
                <CartesianGrid stroke={GRID} vertical={false} />
                <XAxis dataKey="t" hide />
                <YAxis {...AXIS} width={36} allowDecimals={false} tickFormatter={compact} tickCount={3} />
                <Tooltip
                  cursor={{ stroke: "var(--muted-foreground)", strokeWidth: 1 }}
                  content={(p) => <Tip {...(p as TooltipContentProps<number, string>)} bucket={usage.bucket} rows={[{ key: m.key, name: m.title, color: "var(--chart-1)" }]} />}
                />
                <Area
                  type="monotone"
                  dataKey={m.key}
                  stroke="var(--chart-1)"
                  strokeWidth={2}
                  fill="var(--chart-1)"
                  fillOpacity={0.1}
                  activeDot={{ r: 4, stroke: "var(--card)", strokeWidth: 2 }}
                  isAnimationActive={false}
                />
              </AreaChart>
            </ResponsiveContainer>
          </div>
        </figure>
      ))}
    </div>
  );
}

/** The same numbers as a table, newest first, behind a toggle. */
export function UsageTable({ usage }: { usage: Usage }) {
  const [open, setOpen] = useState(false);
  const rows = usage.data.slice().reverse();
  return (
    <div>
      <Button variant="ghost" size="sm" onClick={() => setOpen((o) => !o)} aria-expanded={open}>
        {open ? "Hide the table" : "Show as a table"}
      </Button>
      {open && (
        <div className="mt-2 max-h-72 overflow-auto rounded-md border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>When</TableHead>
                <TableHead className="text-right">Calls</TableHead>
                <TableHead className="text-right">Failed</TableHead>
                <TableHead className="text-right">CPU ms</TableHead>
                <TableHead className="text-right">HTTP</TableHead>
                <TableHead className="text-right">Tokens</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody className="tabular-nums">
              {rows.length === 0 && (
                <TableRow>
                  <TableCell colSpan={6} className="text-center text-muted-foreground">No calls in this period.</TableCell>
                </TableRow>
              )}
              {rows.map((p) => (
                <TableRow key={p.t}>
                  <TableCell>{timeLabel(p.t, usage.bucket, true)}</TableCell>
                  <TableCell className="text-right">{p.invocations.toLocaleString()}</TableCell>
                  <TableCell className="text-right">{p.errors.toLocaleString()}</TableCell>
                  <TableCell className="text-right">{p.cpu_ms.toLocaleString()}</TableCell>
                  <TableCell className="text-right">{p.http_calls.toLocaleString()}</TableCell>
                  <TableCell className="text-right">{p.llm_tokens.toLocaleString()}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </div>
  );
}
