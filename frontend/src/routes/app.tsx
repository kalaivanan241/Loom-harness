import { useEffect, useState } from "react";
import { createFileRoute, Outlet, redirect, useLocation, useRouteContext } from "@tanstack/react-router";
import { CommandPalette } from "@/components/shell/command-palette";
import { Navbar } from "@/components/shell/navbar";
import { Sidebar } from "@/components/shell/sidebar";
import { AssistantPanel } from "@/features/assistant/assistant-panel";
import { ApiError } from "@/lib/api/client";
import { sessionQuery } from "@/lib/api/queries";
import { Realtime } from "@/lib/api/realtime";
import { RealtimeContext } from "@/lib/api/realtime-context";
import { useSession } from "@/stores/session";

export const Route = createFileRoute("/app")({
  beforeLoad: async ({ context, location }) => {
    try {
      const session = await context.queryClient.ensureQueryData(sessionQuery);
      useSession.getState().setSession(session);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        throw redirect({ to: "/login", search: { redirect: location.href } });
      }
      throw e;
    }
  },
  component: AppLayout,
});

function AppLayout() {
  const { queryClient } = useRouteContext({ from: "/app" });
  const { pathname } = useLocation();
  const isHome = pathname === "/app" || pathname === "/app/";

  const [realtime, setRealtime] = useState<Realtime | null>(null);
  useEffect(() => {
    const rt = new Realtime(queryClient);
    rt.start();
    setRealtime(rt);
    return () => rt.stop();
  }, [queryClient]);

  return (
    <RealtimeContext.Provider value={realtime}>
    <div className="flex h-svh flex-col overflow-hidden">
      <a href="#main" className="sr-only focus:not-sr-only focus:absolute focus:z-50 focus:m-2 focus:rounded focus:bg-background focus:px-3 focus:py-1.5">
        Skip to content
      </a>
      <Navbar showSidebarToggle={!isHome} />
      <div className="flex flex-1 overflow-hidden bg-muted/30">
        {!isHome && <Sidebar />}
        <main id="main" className="flex-1 overflow-y-auto bg-background">
          <Outlet />
        </main>
      </div>
      <CommandPalette />
      <AssistantPanel />
    </div>
    </RealtimeContext.Provider>
  );
}
