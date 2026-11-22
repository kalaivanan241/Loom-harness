import { useQuery } from "@tanstack/react-query";
import { Badge } from "@/components/ui/badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { cn } from "@/lib/utils";
import { studioApi, studioKeys, type HostCall } from "./api";
import { TestReportView } from "./proposal";

function Empty({ children }: { children: React.ReactNode }) {
  return <p className="p-4 text-sm text-muted-foreground">{children}</p>;
}

/** A host call and how its permission check went. */
export function CallRow({ c }: { c: HostCall }) {
  const ok = c.outcome === "ok";
  return (
    <TableRow data-testid="host-call">
      <TableCell className="font-mono text-xs whitespace-nowrap">{c.call}</TableCell>
      <TableCell className="max-w-72 truncate font-mono text-xs text-muted-foreground" title={c.args}>
        {c.args}
      </TableCell>
      <TableCell>
        <Badge variant={ok ? "secondary" : "destructive"}>{c.outcome}</Badge>
        {c.permission && <div className="mt-1 font-mono text-xs">needs {c.permission}</div>}
      </TableCell>
    </TableRow>
  );
}

export function CallTable({ calls }: { calls: HostCall[] }) {
  if (calls.length === 0) return <Empty>No host calls.</Empty>;
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Call</TableHead>
          <TableHead>Arguments</TableHead>
          <TableHead>Permission check</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {calls.map((c, i) => (
          <CallRow key={i} c={c} />
        ))}
      </TableBody>
    </Table>
  );
}

const USAGE_LABELS: Record<string, string> = {
  invocations: "Invocations",
  errors: "Errors",
  cpu_ms: "CPU (ms)",
  host_calls: "Host calls",
  http_calls: "HTTP calls",
  llm_tokens: "LLM tokens",
  peak_memory: "Peak memory (bytes)",
};

export function Inspector({ session }: { session: string }) {
  const q = useQuery({
    queryKey: studioKeys.inspect(session),
    queryFn: () => studioApi.inspect(session),
    refetchInterval: 5000,
  });
  const i = q.data;
  if (q.error) return <Empty>{q.error.message}</Empty>;
  if (!i) return <Empty>Loading…</Empty>;
  if (!i.plugin) return <Empty>Nothing is loaded. Build the plugin, then load it into the sandbox.</Empty>;
  const calls = [...i.calls].reverse();
  return (
    <Tabs defaultValue="calls" className="flex h-full min-h-0 flex-col gap-0">
      <TabsList className="mx-2 mt-2">
        <TabsTrigger value="calls">Host calls</TabsTrigger>
        <TabsTrigger value="services">Services</TabsTrigger>
        <TabsTrigger value="registrations">Registrations</TabsTrigger>
        <TabsTrigger value="logs">Logs</TabsTrigger>
        <TabsTrigger value="usage">Usage</TabsTrigger>
        <TabsTrigger value="tests">Tests</TabsTrigger>
      </TabsList>
      <div className="min-h-0 flex-1 overflow-auto">
        <TabsContent value="calls">
          <CallTable calls={calls} />
        </TabsContent>
        <TabsContent value="services">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Plugin</TableHead>
                <TableHead>State</TableHead>
                <TableHead>Requires</TableHead>
                <TableHead>Provides</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {i.services.map((s) => (
                <TableRow key={s.plugin}>
                  <TableCell className="font-medium">
                    {s.plugin} <span className="text-xs text-muted-foreground tabular-nums">{s.version}</span>
                  </TableCell>
                  <TableCell>
                    <Badge variant={s.active ? "secondary" : "destructive"}>{s.active ? "active" : "inactive"}</Badge>
                    {s.waiting_for.length > 0 && <div className="text-xs">waiting for {s.waiting_for.join(", ")}</div>}
                    {s.error && <div className="text-xs text-destructive">{s.error}</div>}
                  </TableCell>
                  <TableCell className="font-mono text-xs">{s.requires?.join(", ")}</TableCell>
                  <TableCell className="font-mono text-xs">{s.provides?.join(", ") || "—"}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TabsContent>
        <TabsContent value="registrations">
          {i.registrations.length === 0 ? (
            <Empty>It registered nothing.</Empty>
          ) : (
            <ul className="space-y-1 p-3 text-sm" data-testid="registrations">
              {i.registrations.map((r) => (
                <li key={`${r.kind}:${r.key}`} className="flex gap-2">
                  <Badge variant="outline">{r.kind}</Badge>
                  <span className="font-mono text-xs">{r.key}</span>
                </li>
              ))}
            </ul>
          )}
        </TabsContent>
        <TabsContent value="logs">
          {i.logs.length === 0 ? (
            <Empty>No log lines yet.</Empty>
          ) : (
            <ul className="divide-y font-mono text-xs">
              {i.logs.map((l, n) => (
                <li key={n} className="flex gap-3 px-3 py-1.5">
                  <span className="text-muted-foreground tabular-nums">{new Date(l.created).toLocaleTimeString()}</span>
                  <span className={cn("w-10 uppercase", l.level === "error" && "text-destructive", l.level === "warn" && "text-amber-600")}>
                    {l.level}
                  </span>
                  <span className="min-w-0 flex-1 break-words">
                    {l.message}
                    {l.fields !== null && <span className="text-muted-foreground"> {JSON.stringify(l.fields)}</span>}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </TabsContent>
        <TabsContent value="usage">
          <dl className="grid grid-cols-2 gap-x-6 gap-y-2 p-3 text-sm sm:grid-cols-3">
            {Object.entries(i.usage ?? {}).map(([k, v]) => (
              <div key={k}>
                <dt className="text-xs text-muted-foreground">{USAGE_LABELS[k] ?? k}</dt>
                <dd className="font-semibold tabular-nums">{Number(v).toLocaleString()}</dd>
              </div>
            ))}
          </dl>
          {i.http.length > 0 && (
            <div className="px-3 pb-3">
              <h4 className="text-xs font-medium">HTTP requests (mocked unless approved)</h4>
              <ul className="font-mono text-xs">
                {i.http.map((h, n) => (
                  <li key={n}>
                    {h.method} {h.url}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </TabsContent>
        <TabsContent value="tests" className="p-3">
          {i.tests ? <TestReportView report={i.tests} /> : <Empty>The tests haven't run yet.</Empty>}
        </TabsContent>
      </div>
    </Tabs>
  );
}
