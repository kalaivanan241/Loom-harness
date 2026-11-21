import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { request } from "@/lib/api/client";

export interface PluginPageInfo {
  route: string;
  label: string;
  bundle: string;
  component: string;
}

export function usePluginPage(route: string) {
  const q = useQuery({
    queryKey: ["plugin-pages"],
    queryFn: async () => (await request<{ data: PluginPageInfo[] }>("/api/plugins/pages")).data,
    staleTime: 5 * 60_000,
  });
  return { isPending: q.isPending, page: q.data?.find((p) => p.route === route) ?? null };
}

/**
 * A page shipped by an app as a JS bundle. The bundle exports a function
 * (named by `component`, or the default export) that mounts into a DOM
 * element and may return an unmount function:
 *
 *   export function mount(el, { navigate }) { ...; return () => {...} }
 *
 * This keeps plugins independent of the desk's UI framework.
 */
export function PluginPage({ page }: { page: PluginPageInfo }) {
  const ref = useRef<HTMLDivElement>(null);
  const router = useRouter();
  const [error, setError] = useState("");

  useEffect(() => {
    let cleanup: (() => void) | undefined;
    let cancelled = false;
    import(/* @vite-ignore */ page.bundle)
      .then((mod: Record<string, unknown>) => {
        const mount = (mod[page.component] ?? mod.default) as
          | ((el: HTMLElement, api: { navigate: (href: string) => void }) => (() => void) | void)
          | undefined;
        if (cancelled || !ref.current) return;
        if (typeof mount !== "function") {
          setError(`Plugin "${page.label}" does not export a mount function named "${page.component}"`);
          return;
        }
        cleanup = mount(ref.current, { navigate: (href) => void router.navigate({ href }) }) ?? undefined;
      })
      .catch((e: unknown) => setError(`Failed to load plugin: ${e instanceof Error ? e.message : String(e)}`));
    return () => {
      cancelled = true;
      cleanup?.();
    };
  }, [page, router]);

  return (
    <div className="h-full">
      {error && (
        <Alert variant="destructive" className="m-6">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      <div ref={ref} className="h-full" />
    </div>
  );
}
