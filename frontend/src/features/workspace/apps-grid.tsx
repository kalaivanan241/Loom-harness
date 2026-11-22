import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { LayoutGrid } from "lucide-react";
import { AppIcon, APP_COLORS } from "@/components/shell/icons";
import { Spinner } from "@/components/shell/spinner";
import { PluginWidgets } from "@/features/plugins/plugin-ui-page";
import { appsQuery } from "@/lib/api/queries";

/** Home: one tile per installed app. */
export function AppsGrid() {
  const { data, isPending } = useQuery(appsQuery);
  if (isPending) return <Spinner className="h-64" />;
  if (!data || data.length === 0) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center">
        <LayoutGrid className="size-10 text-muted-foreground" />
        <p className="font-medium">No apps installed</p>
        <p className="text-sm text-muted-foreground">
          Run <code className="rounded border bg-muted px-1.5 py-0.5 font-mono text-xs">loom new-app my_app</code> or ask the assistant to build one.
        </p>
        <div className="mt-6 w-full max-w-4xl text-left">
          <PluginWidgets />
        </div>
      </div>
    );
  }
  return (
    <div className="p-4 md:p-8">
      <div className="mx-auto grid max-w-4xl grid-cols-3 gap-6 rounded-xl border bg-card p-6 sm:grid-cols-4 md:grid-cols-6 md:p-10">
        {data.map((app, i) => (
          <Link
            key={app.name}
            to="/app/$doctype"
            params={{ doctype: app.name }}
            className="group flex flex-col items-center gap-2 rounded-lg p-1 outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span
              className="flex size-14 items-center justify-center rounded-2xl text-white shadow-md transition-transform group-hover:scale-105"
              style={{ backgroundColor: app.color || APP_COLORS[i % APP_COLORS.length] }}
            >
              <AppIcon name={app.icon} className="size-7" />
            </span>
            <span className="text-center text-xs font-medium text-muted-foreground group-hover:text-foreground">
              {app.title || app.name}
            </span>
          </Link>
        ))}
      </div>
      <div className="mx-auto mt-6 max-w-4xl">
        <PluginWidgets />
      </div>
    </div>
  );
}
