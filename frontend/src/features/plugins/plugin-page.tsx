import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CircleCheck, CircleX, Download, ShieldAlert } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { PageHeader } from "@/components/shell/page-header";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { relativeTime } from "@/lib/meta/format";
import { cn } from "@/lib/utils";
import { bytes, compact, disableNow, logQuery, pluginKeys, pluginQuery, setTrusted, usageQuery, type PluginDetail, type Quota } from "./api";
import { PluginSetup } from "./setup";
import { pluginUiQuery } from "./ui-api";
import { StatePill } from "./state";
import { ActivityChart, ResourceCharts, UsageTable } from "./usage-charts";

const RANGES = [
  { hours: 6, label: "6 hours" },
  { hours: 24, label: "24 hours" },
  { hours: 168, label: "7 days" },
];

export function PluginPage({ name }: { name: string }) {
  const [hours, setHours] = useState(24);
  const { data: plugin, error } = useQuery(pluginQuery(name));
  const { data: usage } = useQuery(usageQuery(name, hours));

  if (error) return <p className="p-6 text-sm text-destructive">{error.message}</p>;
  if (!plugin) return <Skeleton className="m-6 h-64" />;
  const status = { state: plugin.state, active: plugin.here?.active ?? false, waiting_for: plugin.here?.waiting_for ?? [], error: plugin.here?.error ?? null };

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title={plugin.manifest.title}
        subtitle={`${plugin.name} ${plugin.version} · namespace ${plugin.manifest.namespace}`}
        breadcrumb={{ label: "Plugins", to: "/app/plugins" }}
        badge={<StatePill plugin={status} />}
        actions={
          <>
            <Button variant="ghost" size="sm" asChild>
              <a href={`/api/plugins/${encodeURIComponent(plugin.name)}/export`} download>
                <Download /> Export data
              </a>
            </Button>
            {plugin.state === "enabled" && <DisableNow name={plugin.name} title={plugin.manifest.title} />}
          </>
        }
      />
      <div className="mx-auto flex w-full max-w-6xl flex-1 flex-col gap-4 overflow-y-auto p-4 md:p-6">
        {plugin.manifest.description && <p className="text-sm text-muted-foreground">{plugin.manifest.description}</p>}
        <Problems plugin={plugin} />
        <DeskCode plugin={plugin} />
        <PluginSetup key={`${plugin.version}:${JSON.stringify(plugin.settings)}`} plugin={plugin} />

        <Card>
          <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
            <CardTitle>Usage</CardTitle>
            <Tabs value={String(hours)} onValueChange={(v) => setHours(Number(v))}>
              <TabsList>
                {RANGES.map((r) => (
                  <TabsTrigger key={r.hours} value={String(r.hours)}>
                    {r.label}
                  </TabsTrigger>
                ))}
              </TabsList>
            </Tabs>
          </CardHeader>
          <CardContent className="flex flex-col gap-6">
            {!usage ? (
              <Skeleton className="h-72" />
            ) : usage.totals.invocations === 0 ? (
              <p className="py-6 text-center text-sm text-muted-foreground">No calls in the last {RANGES.find((r) => r.hours === hours)?.label}.</p>
            ) : (
              <>
                <Totals totals={usage.totals} />
                <ActivityChart usage={usage} />
                <ResourceCharts usage={usage} />
                <UsageTable usage={usage} />
              </>
            )}
          </CardContent>
        </Card>

        <div className="grid gap-4 lg:grid-cols-2">
          <Card>
            <CardHeader>
              <CardTitle>Quotas</CardTitle>
            </CardHeader>
            <CardContent className="flex flex-col gap-4">
              {plugin.quotas.map((q) => (
                <Meter key={q.name} quota={q} />
              ))}
              <p className="text-xs text-muted-foreground">Set in plugin.json under limits; a plugin over a quota gets a QuotaExceeded error.</p>
            </CardContent>
          </Card>
          <InThisProcess plugin={plugin} />
        </div>

        <div className="grid gap-4 lg:grid-cols-2">
          <Card>
            <CardHeader>
              <CardTitle>What it may do</CardTitle>
            </CardHeader>
            <CardContent>
              {plugin.permissions.length === 0 ? (
                <p className="text-sm text-muted-foreground">No permissions beyond its own data.</p>
              ) : (
                <ul className="flex flex-col gap-2 text-sm">
                  {plugin.permissions.map((p) => (
                    <li key={p.permission}>
                      {p.description}
                      <code className="ml-2 text-xs text-muted-foreground">{p.permission}</code>
                    </li>
                  ))}
                </ul>
              )}
            </CardContent>
          </Card>
          <History plugin={plugin} />
        </div>

        <Log name={plugin.name} />
      </div>
    </div>
  );
}

/** Slots and field types run in the desk itself, so they wait for a System Manager's trust. */
function DeskCode({ plugin }: { plugin: PluginDetail }) {
  const qc = useQueryClient();
  const desk = (plugin.here?.registrations ?? []).filter((r) => r.kind === "slot" || r.kind === "fieldtype");
  const change = useMutation({
    mutationFn: (trusted: boolean) => setTrusted(plugin.name, trusted),
    onSuccess: (r) => {
      toast.success(r.trusted ? `${plugin.manifest.title} now runs in the desk` : `${plugin.manifest.title} no longer runs in the desk`);
      void qc.invalidateQueries({ queryKey: pluginKeys.one(plugin.name) });
      void qc.invalidateQueries({ queryKey: pluginUiQuery.queryKey });
    },
    onError: (e) => toast.error(e.message),
  });
  if (desk.length === 0) return null;
  return (
    <Alert>
      <ShieldAlert />
      <AlertTitle>{plugin.trusted ? "Trusted to run in the desk" : "Wants to run code in the desk"}</AlertTitle>
      <AlertDescription className="flex flex-col gap-2">
        <p>
          It has code for {desk.map((r) => (r.kind === "slot" ? `the ${r.key} area` : `the ${r.key} field type`)).join(", ")}.{" "}
          {plugin.trusted
            ? "This code runs as whoever is signed in, with everything they can do. Upgrading the plugin stops it until you trust it again."
            : "Unlike its pages, this code would run in the desk itself, as whoever is signed in, with everything they can do. Trust only plugins whose code you have reviewed."}
        </p>
        {plugin.trusted ? (
          <Button variant="outline" size="sm" className="self-start" disabled={change.isPending} onClick={() => change.mutate(false)}>
            Stop trusting it
          </Button>
        ) : (
          <AlertDialog>
            <AlertDialogTrigger asChild>
              <Button variant="outline" size="sm" className="self-start">
                Trust it
              </Button>
            </AlertDialogTrigger>
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>Trust {plugin.manifest.title} {plugin.version}?</AlertDialogTitle>
                <AlertDialogDescription>
                  Its code will run in the desk for everyone, with each person's own access. This is recorded in its history.
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>Not now</AlertDialogCancel>
                <AlertDialogAction onClick={() => change.mutate(true)}>Trust it</AlertDialogAction>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        )}
      </AlertDescription>
    </Alert>
  );
}

function Problems({ plugin }: { plugin: PluginDetail }) {
  const startError = plugin.here?.error;
  const waiting = plugin.here?.waiting_for ?? [];
  if (!plugin.disabled_reason && !startError && waiting.length === 0) return null;
  return (
    <Alert variant={plugin.disabled_reason || startError ? "destructive" : "default"}>
      <AlertTriangle />
      <AlertTitle>{plugin.disabled_reason ? "Disabled" : startError ? "It didn't start" : "Waiting for services"}</AlertTitle>
      <AlertDescription>
        {plugin.disabled_reason && <p>{plugin.disabled_reason.replace(/^./, (c) => c.toUpperCase())}.</p>}
        {startError && <p>{startError}</p>}
        {waiting.length > 0 && <p>No active plugin provides {waiting.join(", ")}.</p>}
        {plugin.last_errors.length > 0 && (
          <ul className="mt-1 list-disc pl-4 font-mono text-xs">
            {plugin.last_errors.slice(0, 5).map((e, i) => (
              <li key={i}>{e}</li>
            ))}
          </ul>
        )}
        {plugin.state === "disabled" && <p className="mt-1">Fix the cause, then enable it again with a changeset.</p>}
      </AlertDescription>
    </Alert>
  );
}

function Totals({ totals }: { totals: { invocations: number; errors: number; cpu_ms: number; http_calls: number; llm_tokens: number } }) {
  const rate = totals.invocations ? (totals.errors / totals.invocations) * 100 : 0;
  const tiles = [
    { label: "Calls", value: compact(totals.invocations) },
    { label: "Failed", value: compact(totals.errors), note: totals.invocations ? `${rate.toFixed(rate < 10 ? 1 : 0)}% of calls` : undefined },
    { label: "CPU time", value: totals.cpu_ms < 1000 ? `${totals.cpu_ms} ms` : `${(totals.cpu_ms / 1000).toFixed(1)} s` },
    { label: "HTTP calls", value: compact(totals.http_calls) },
    { label: "LLM tokens", value: compact(totals.llm_tokens) },
  ];
  return (
    <dl className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5">
      {tiles.map((t) => (
        <div key={t.label} className="rounded-md border px-3 py-2">
          <dt className="text-xs text-muted-foreground">{t.label}</dt>
          <dd className="text-xl font-semibold">{t.value}</dd>
          {t.note && <dd className="text-xs text-muted-foreground">{t.note}</dd>}
        </div>
      ))}
    </dl>
  );
}

const QUOTA_LABELS: Record<Quota["name"], string> = {
  http_calls_per_minute: "HTTP calls this minute",
  llm_tokens_per_day: "LLM tokens today",
  emails_per_day: "Emails today",
};

function Meter({ quota }: { quota: Quota }) {
  const share = quota.limit ? Math.min(1, quota.used / quota.limit) : 0;
  const level = share >= 1 ? "full" : share >= 0.8 ? "near" : "ok";
  const fill = { ok: "bg-primary", near: "bg-chart-warning", full: "bg-chart-error" }[level];
  const track = { ok: "bg-primary/15", near: "bg-chart-warning/20", full: "bg-chart-error/20" }[level];
  const Icon = { ok: CircleCheck, near: AlertTriangle, full: CircleX }[level];
  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center gap-2 text-sm">
        <span>{QUOTA_LABELS[quota.name]}</span>
        <span className="ml-auto tabular-nums text-muted-foreground">
          {quota.used.toLocaleString()} of {quota.limit.toLocaleString()}
        </span>
      </div>
      <div
        className={cn("h-2 overflow-hidden rounded-full", track)}
        role="meter"
        aria-label={QUOTA_LABELS[quota.name]}
        aria-valuemin={0}
        aria-valuemax={quota.limit}
        aria-valuenow={quota.used}
      >
        <div className={cn("h-full rounded-full", fill)} style={{ width: `${share * 100}%` }} />
      </div>
      {level !== "ok" && (
        <span className="flex items-center gap-1 text-xs text-muted-foreground">
          <Icon className="size-3.5" aria-hidden />
          {level === "full" ? "Used up: further calls are refused" : "Near the limit"}
        </span>
      )}
    </div>
  );
}

function InThisProcess({ plugin }: { plugin: PluginDetail }) {
  const here = plugin.here;
  const byKind = new Map<string, string[]>();
  for (const r of here?.registrations ?? []) byKind.set(r.kind, [...(byKind.get(r.kind) ?? []), r.key]);
  return (
    <Card>
      <CardHeader>
        <CardTitle>Running here</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-3 text-sm">
        {!here?.active ? (
          <p className="text-muted-foreground">Not running in this server process.</p>
        ) : (
          <>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
              {[...byKind].map(([kind, keys]) => (
                <div key={kind} className="contents">
                  <dt className="text-muted-foreground">{kind}</dt>
                  <dd className="break-words font-mono text-xs leading-5">{keys.join(", ")}</dd>
                </div>
              ))}
            </dl>
            {here.pool && (
              <p className="text-xs text-muted-foreground">
                {plural(here.pool.created, "runtime")} started
                {here.pool.discarded > 0 && ` (${here.pool.discarded} discarded after a limit)`}, {here.pool.idle} idle
                {here.pool.peak_running > 0 && `, at most ${here.pool.peak_running} busy at once, peak heap ${bytes(here.pool.peak_memory)}`}; bytecode{" "}
                {bytes(here.pool.bytecode_bytes)}.
              </p>
            )}
          </>
        )}
      </CardContent>
    </Card>
  );
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

function History({ plugin }: { plugin: PluginDetail }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>History</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-3 text-sm">
        <ul className="flex flex-col gap-1">
          {plugin.versions.map((v) => (
            <li key={v.version} className="flex flex-wrap gap-x-2">
              <span className="font-medium tabular-nums">{v.version}</span>
              <span className="text-muted-foreground">
                installed {relativeTime(v.created)}
                {v.installed_by && ` by ${v.installed_by}`}
              </span>
              <code className="text-xs text-muted-foreground" title={v.package}>
                {v.package.slice(0, 12)}
              </code>
            </li>
          ))}
        </ul>
        {plugin.audit.length > 0 && (
          <ul className="flex flex-col gap-1 border-t pt-3">
            {plugin.audit.slice(0, 10).map((a, i) => (
              <li key={i} className="flex flex-wrap gap-x-2">
                <span>{a.action.replace(/_/g, " ")}</span>
                <span className="text-muted-foreground">
                  {a.user} · {relativeTime(a.created)}
                </span>
                {typeof a.detail.reason === "string" && a.detail.reason && <span className="w-full text-xs text-muted-foreground">{a.detail.reason}</span>}
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}

const LEVELS = ["all", "info", "warn", "error"] as const;

function Log({ name }: { name: string }) {
  const [level, setLevel] = useState<(typeof LEVELS)[number]>("all");
  const { data } = useQuery(logQuery(name));
  const order = { debug: 0, info: 1, warn: 2, error: 3 };
  const lines = (data ?? []).filter((l) => level === "all" || order[l.level] >= order[level]);
  return (
    <Card>
      <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
        <CardTitle>Log</CardTitle>
        <Tabs value={level} onValueChange={(v) => setLevel(v as typeof level)}>
          <TabsList>
            {LEVELS.map((l) => (
              <TabsTrigger key={l} value={l}>
                {l === "all" ? "All" : l === "info" ? "Info and up" : l === "warn" ? "Warnings and up" : "Errors"}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
      </CardHeader>
      <CardContent>
        {lines.length === 0 ? (
          <p className="text-sm text-muted-foreground">Nothing logged{level !== "all" && " at this level"}.</p>
        ) : (
          <ol className="max-h-96 overflow-auto rounded-md border font-mono text-xs">
            {lines.map((l) => (
              <li key={l.id} className="flex gap-3 border-b px-3 py-1.5 last:border-0">
                <time className="shrink-0 text-muted-foreground" dateTime={l.created}>
                  {new Date(l.created).toLocaleTimeString()}
                </time>
                <span className={cn("w-10 shrink-0 uppercase", l.level === "error" ? "text-destructive" : "text-muted-foreground")}>{l.level}</span>
                <span className="min-w-0 break-words">
                  {l.message}
                  {Object.keys(l.fields).length > 0 && <span className="text-muted-foreground"> {JSON.stringify(l.fields)}</span>}
                </span>
              </li>
            ))}
          </ol>
        )}
      </CardContent>
    </Card>
  );
}

function DisableNow({ name, title }: { name: string; title: string }) {
  const qc = useQueryClient();
  const [reason, setReason] = useState("");
  const disable = useMutation({
    mutationFn: () => disableNow(name, reason),
    onSuccess: (r) => {
      toast.success(r.message);
      void qc.invalidateQueries({ queryKey: pluginKeys.all });
    },
    onError: (e) => toast.error(e.message),
  });
  return (
    <AlertDialog>
      <AlertDialogTrigger asChild>
        <Button variant="outline" size="sm">
          Disable now
        </Button>
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Disable {title} now?</AlertDialogTitle>
          <AlertDialogDescription>
            It stops in every process at once, without a changeset; its queued jobs wait. This is for incidents: enabling it again takes a
            changeset. The reason goes in the audit trail.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Why (e.g. it's sending duplicate emails)" aria-label="Reason" />
        <AlertDialogFooter>
          <AlertDialogCancel>Keep it running</AlertDialogCancel>
          <AlertDialogAction onClick={() => disable.mutate()} disabled={disable.isPending}>
            Disable now
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
