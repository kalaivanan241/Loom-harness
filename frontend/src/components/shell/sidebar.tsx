import { useQuery } from "@tanstack/react-query";
import { Link, useLocation, useRouter } from "@tanstack/react-router";
import { ChevronLeft, Home } from "lucide-react";
import { appsQuery, doctypesQuery } from "@/lib/api/queries";
import type { AppInfo } from "@/lib/api/types";
import { cn } from "@/lib/utils";
import { useUi } from "@/stores/ui";
import { AppIcon } from "./icons";

/** The app the current route belongs to: the app's own page, one of its
 * DocTypes (by module) or one of its workspace routes. */
export function currentApp(path: string, apps: AppInfo[], doctypes: Array<{ name: string; module: string }>): AppInfo | null {
  for (const app of apps) {
    if (path === `/app/${app.name}` || path.startsWith(`/app/${app.name}/`)) return app;
  }
  const parts = path.split("/");
  if (parts[1] === "app" && parts[2]) {
    const dt = doctypes.find((d) => d.name === decodeURIComponent(parts[2] ?? ""));
    if (dt) {
      const app = apps.find((a) => a.modules?.includes(dt.module));
      if (app) return app;
    }
  }
  for (const app of apps) {
    if (app.workspace?.some((w) => path === w.route || path.startsWith(`${w.route}/`))) return app;
  }
  return null;
}

export function Sidebar() {
  const collapsed = useUi((s) => s.sidebarCollapsed);
  const toggle = useUi((s) => s.toggleSidebar);
  const { pathname } = useLocation();
  const router = useRouter();
  const apps = useQuery(appsQuery);
  const doctypes = useQuery(doctypesQuery);
  const app = currentApp(pathname, apps.data ?? [], doctypes.data ?? []);
  const items = (app?.workspace ?? []).filter((w) => !w.display || w.display !== "icons");
  const active = (route: string) => pathname === route || pathname.startsWith(`${route}/`);

  return (
    <aside
      className={cn(
        "hidden shrink-0 flex-col border-r bg-sidebar transition-[width] md:flex",
        collapsed ? "w-14" : "w-56",
      )}
      aria-label="App navigation"
    >
      <nav className="flex-1 space-y-0.5 overflow-y-auto p-2">
        {app && (
          <Link
            to="/app/$doctype"
            params={{ doctype: app.name }}
            className={cn(
              "flex items-center gap-2.5 rounded-md px-2.5 py-1.5 text-sm",
              pathname === `/app/${app.name}`
                ? "bg-sidebar-accent font-medium text-sidebar-accent-foreground"
                : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground",
            )}
            title={app.title}
          >
            <Home className="size-4 shrink-0" />
            {!collapsed && <span className="truncate">{app.title}</span>}
          </Link>
        )}
        {items.length > 0 && <div className="mx-2 my-2 border-t" />}
        {items.map((item) => (
          <a
            key={item.route}
            href={item.route}
            onClick={(e) => {
              e.preventDefault();
              void router.navigate({ href: item.route });
            }}
            className={cn(
              "flex items-center gap-2.5 rounded-md px-2.5 py-1.5 text-sm",
              active(item.route)
                ? "bg-sidebar-accent font-medium text-sidebar-accent-foreground"
                : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground",
            )}
            title={item.label}
          >
            <AppIcon name={item.icon} className="size-4 shrink-0" />
            {!collapsed && <span className="truncate">{item.label}</span>}
          </a>
        ))}
        {!app && !collapsed && <p className="px-2.5 py-6 text-center text-xs text-muted-foreground">Open an app from Home</p>}
      </nav>
      <button
        type="button"
        onClick={toggle}
        className="flex items-center justify-center gap-2 border-t p-2 text-xs text-muted-foreground hover:text-foreground"
        aria-label={collapsed ? "Expand sidebar" : "Collapse sidebar"}
      >
        <ChevronLeft className={cn("size-4 transition-transform", collapsed && "rotate-180")} />
        {!collapsed && "Collapse"}
      </button>
    </aside>
  );
}
