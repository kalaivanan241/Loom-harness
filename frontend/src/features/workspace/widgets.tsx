import { useQuery } from "@tanstack/react-query";
import { Link, useRouter } from "@tanstack/react-router";
import { ExternalLink } from "lucide-react";
import { Bar, BarChart, CartesianGrid, Cell, Line, LineChart, Pie, PieChart, ResponsiveContainer, Tooltip, XAxis, YAxis, Legend } from "recharts";
import { Skeleton } from "@/components/ui/skeleton";
import { docKeys } from "@/lib/api/keys";
import { api } from "@/lib/api/resource";
import type { DashboardWidget } from "@/lib/api/types";
import { groupDigits } from "@/lib/meta/format";

const COLORS = ["var(--chart-1)", "var(--chart-2)", "var(--chart-3)", "var(--chart-4)", "var(--chart-5)"];

function filtersOf(w: DashboardWidget) {
  return w.filters && (Array.isArray(w.filters) ? w.filters.length > 0 : Object.keys(w.filters).length > 0)
    ? w.filters
    : undefined;
}

export function NumberWidget({ widget }: { widget: DashboardWidget }) {
  const filters = filtersOf(widget);
  const { data, isPending, error } = useQuery({
    queryKey: docKeys.aggregate(widget.doctype ?? "", { filters, agg: widget.aggregate, field: widget.value_field }),
    queryFn: async () =>
      widget.aggregate === "sum"
        ? ((await api.aggregate(widget.doctype ?? "", { aggregate: "sum", field: widget.value_field, filters, groupBy: undefined })) as unknown as { value: string })
        : api.count(widget.doctype ?? "", filters),
    enabled: Boolean(widget.doctype),
  });
  const value = data && "value" in data ? data.value : undefined;
  return (
    <div>
      {widget.doctype ? (
        <Link to="/app/$doctype" params={{ doctype: widget.doctype }} className="block text-2xl font-bold tracking-tight tabular-nums hover:text-primary" style={{ color: widget.color }}>
          {isPending ? <Skeleton className="h-8 w-16" /> : error ? "—" : groupDigits(String(value ?? "0").replace(/(\.\d*?)0+$/, "$1").replace(/\.$/, ""))}
        </Link>
      ) : (
        <span className="text-2xl font-bold">—</span>
      )}
      <p className="mt-0.5 text-xs text-muted-foreground">{widget.label}</p>
    </div>
  );
}

export function ShortcutWidget({ widget }: { widget: DashboardWidget }) {
  const router = useRouter();
  return (
    <button
      type="button"
      className="flex w-full items-center gap-3 text-left text-sm font-medium text-primary hover:underline"
      onClick={() => widget.route && void router.navigate({ href: widget.route })}
    >
      <span className="flex size-8 items-center justify-center rounded-lg bg-primary/10">
        <ExternalLink className="size-4" />
      </span>
      {widget.label}
    </button>
  );
}

export function ChartWidget({ widget }: { widget: DashboardWidget }) {
  const filters = filtersOf(widget);
  const { data = [], isPending } = useQuery({
    queryKey: docKeys.aggregate(widget.doctype ?? "", { group: widget.field, filters, agg: widget.aggregate, field: widget.value_field }),
    queryFn: () =>
      api.aggregate(widget.doctype ?? "", {
        groupBy: widget.field,
        aggregate: widget.aggregate ?? "count",
        field: widget.value_field,
        filters,
      }),
    enabled: Boolean(widget.doctype && widget.field),
  });
  const rows = data.map((r) => ({ label: r.key === null || r.key === "" ? "(empty)" : String(r.key), value: Number(r.value) }));

  return (
    <div>
      <p className="mb-3 text-sm font-semibold">{widget.label}</p>
      {isPending ? (
        <Skeleton className="h-48 w-full" />
      ) : rows.length === 0 ? (
        <p className="py-8 text-center text-xs text-muted-foreground">No data</p>
      ) : (
        <div className="h-52" role="img" aria-label={`${widget.label} chart`}>
          <ResponsiveContainer width="100%" height="100%">
            {widget.chart_type === "line" ? (
              <LineChart data={rows}>
                <CartesianGrid strokeDasharray="3 3" vertical={false} />
                <XAxis dataKey="label" fontSize={11} />
                <YAxis fontSize={11} width={40} />
                <Tooltip />
                <Line type="monotone" dataKey="value" stroke={widget.color || COLORS[0]} strokeWidth={2} dot />
              </LineChart>
            ) : widget.chart_type === "donut" ? (
              <PieChart>
                <Pie data={rows} dataKey="value" nameKey="label" innerRadius="60%" outerRadius="85%" paddingAngle={2}>
                  {rows.map((_, i) => (
                    <Cell key={i} fill={COLORS[i % COLORS.length]} />
                  ))}
                </Pie>
                <Tooltip />
                <Legend verticalAlign="middle" align="right" layout="vertical" iconSize={10} wrapperStyle={{ fontSize: 12 }} />
              </PieChart>
            ) : (
              <BarChart data={rows} layout={widget.direction === "vertical" ? "horizontal" : "vertical"}>
                <CartesianGrid strokeDasharray="3 3" horizontal={widget.direction === "vertical"} vertical={widget.direction !== "vertical"} />
                {widget.direction === "vertical" ? (
                  <>
                    <XAxis dataKey="label" fontSize={11} />
                    <YAxis fontSize={11} width={40} />
                  </>
                ) : (
                  <>
                    <XAxis type="number" fontSize={11} />
                    <YAxis type="category" dataKey="label" fontSize={11} width={90} />
                  </>
                )}
                <Tooltip />
                <Bar dataKey="value" radius={4}>
                  {rows.map((_, i) => (
                    <Cell key={i} fill={widget.color || COLORS[i % COLORS.length]} />
                  ))}
                </Bar>
              </BarChart>
            )}
          </ResponsiveContainer>
        </div>
      )}
    </div>
  );
}
