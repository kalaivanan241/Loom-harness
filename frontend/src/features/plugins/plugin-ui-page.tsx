import { useQuery } from "@tanstack/react-query";
import { PageHeader } from "@/components/shell/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { pluginUiQuery, type UiEntry } from "./ui-api";
import { PluginFrame } from "./ui-frame";

/** The page whose route is the longest prefix of `path`, and the rest of the path. */
export function findPage(entries: UiEntry[], namespace: string, path: string): { page: UiEntry; rest: string } | null {
  const pages = entries
    .filter((e) => e.kind === "page" && e.namespace === namespace)
    .filter((e) => path === e.key || path.startsWith(e.key + "/"))
    .sort((a, b) => b.key.length - a.key.length);
  const page = pages[0];
  return page ? { page, rest: path.slice(page.key.length) } : null;
}

export function PluginUiPage({ namespace, path }: { namespace: string; path: string }) {
  const { data, isLoading, error } = useQuery(pluginUiQuery);
  if (isLoading) return <Skeleton className="m-6 h-64" />;
  if (error) return <p className="p-6 text-sm text-destructive">{error.message}</p>;
  const found = data && findPage(data.data, namespace, path);
  if (!found) {
    return (
      <div className="flex h-full flex-col">
        <PageHeader title="Page not found" />
        <p className="p-6 text-sm text-muted-foreground">No running plugin has a page at /app/p/{namespace}/{path}.</p>
      </div>
    );
  }
  return (
    <div className="flex h-full flex-col">
      <PageHeader title={found.page.title} subtitle={`From the ${found.page.plugin} plugin`} />
      <PluginFrame key={`${found.page.plugin}/${found.page.key}`} entry={found.page} origin={data.origin} path={found.rest} className="flex-1" />
    </div>
  );
}

const HEIGHT = { small: "h-40", medium: "h-72", large: "h-[28rem]" } as const;

/** Plugins' widgets, for the home page. */
export function PluginWidgets() {
  const { data } = useQuery(pluginUiQuery);
  const widgets = (data?.data ?? []).filter((e) => e.kind === "widget");
  if (widgets.length === 0) return null;
  return (
    <section className="flex flex-col gap-3" aria-label="Plugin widgets">
      <h2 className="text-sm font-medium text-muted-foreground">From plugins</h2>
      <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
        {widgets.map((w) => (
          <div key={`${w.plugin}/${w.key}`} className={w.size === "large" ? "md:col-span-2" : undefined}>
            <div className="overflow-hidden rounded-lg border bg-card">
              <div className="border-b px-3 py-2 text-sm font-medium">{w.title}</div>
              <PluginFrame entry={w} origin={data?.origin ?? null} className={HEIGHT[w.size ?? "medium"]} />
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}
