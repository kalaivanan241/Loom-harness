import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { FlaskConical } from "lucide-react";
import { Button } from "@/components/ui/button";
import { PageHeader } from "@/components/shell/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { pluginsQuery } from "./api";
import { StatePill } from "./state";

export function PluginList() {
  const { data, isLoading, error } = useQuery(pluginsQuery);
  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title="Plugins"
        subtitle="Installed plugins and how they're doing. Install, upgrade and enable them with changesets."
        actions={
          <Button size="sm" variant="outline" asChild>
            <Link to="/app/studio">
              <FlaskConical className="size-4" /> Plugin Studio
            </Link>
          </Button>
        }
      />
      <div className="mx-auto w-full max-w-5xl flex-1 overflow-y-auto p-4 md:p-6">
        {error && <p className="text-sm text-destructive">{error.message}</p>}
        {isLoading && <Skeleton className="h-40 w-full" />}
        {data && data.length === 0 && (
          <p className="rounded-md border border-dashed p-8 text-center text-sm text-muted-foreground">
            No plugins are installed. Upload a .loomplugin package and install it with a changeset.
          </p>
        )}
        {data && data.length > 0 && (
          <div className="overflow-x-auto rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Plugin</TableHead>
                  <TableHead>Version</TableHead>
                  <TableHead>State</TableHead>
                  <TableHead className="text-right">Calls, 24 h</TableHead>
                  <TableHead className="text-right">Failed, 24 h</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {data.map((p) => {
                  const rate = p.last_day.invocations ? p.last_day.errors / p.last_day.invocations : 0;
                  return (
                    <TableRow key={p.name}>
                      <TableCell>
                        <Link to="/app/plugins/$name" params={{ name: p.name }} className="font-medium hover:text-primary hover:underline">
                          {p.name}
                        </Link>
                        {p.disabled_reason && <div className="max-w-md truncate text-xs text-muted-foreground">{p.disabled_reason}</div>}
                      </TableCell>
                      <TableCell className="tabular-nums">{p.version}</TableCell>
                      <TableCell>
                        <StatePill plugin={p} />
                      </TableCell>
                      <TableCell className="text-right tabular-nums">{p.last_day.invocations.toLocaleString()}</TableCell>
                      <TableCell className="text-right tabular-nums">
                        {p.last_day.errors.toLocaleString()}
                        {p.last_day.errors > 0 && <span className="ml-1 text-xs text-muted-foreground">({(rate * 100).toFixed(rate < 0.1 ? 1 : 0)}%)</span>}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          </div>
        )}
      </div>
    </div>
  );
}
