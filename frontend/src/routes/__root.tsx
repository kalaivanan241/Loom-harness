import type { QueryClient } from "@tanstack/react-query";
import { createRootRouteWithContext, Outlet } from "@tanstack/react-router";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";
import { useApplyTheme } from "@/features/workspace/theme";

export interface RouterContext {
  queryClient: QueryClient;
}

export const Route = createRootRouteWithContext<RouterContext>()({
  component: Root,
  notFoundComponent: () => (
    <div className="flex h-svh flex-col items-center justify-center gap-2">
      <p className="text-lg font-semibold">Page not found</p>
      <a href="/app" className="text-sm text-primary underline-offset-4 hover:underline">
        Go home
      </a>
    </div>
  ),
});

function Root() {
  useApplyTheme();
  return (
    <TooltipProvider delayDuration={300}>
      <Outlet />
      <Toaster position="bottom-right" richColors closeButton />
    </TooltipProvider>
  );
}
