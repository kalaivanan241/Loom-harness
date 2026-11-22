import { useQuery } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { useEffect, useRef } from "react";
import { toast } from "sonner";
import { request } from "@/lib/api/client";
import { cn } from "@/lib/utils";
import { entryUrl, pluginUiQuery, type UiEntry } from "./ui-api";

/**
 * Trusted plugins' code in the desk itself: slots and field types. The
 * server lists them only for plugins a System Manager has trusted. Each is
 * an ES module exporting
 *
 *   mount(element, props) → unmount() | { update?(props), unmount() }
 *
 * so plugins needn't share the desk's framework. The desk unmounts it when
 * the page changes and when the plugin is disabled or no longer trusted;
 * a module that doesn't say how to unmount isn't mounted at all.
 */
type Handle = { update?: (props: unknown) => void; unmount: () => void };
type Module = { mount?: (el: HTMLElement, props: unknown) => unknown };

function handleOf(out: unknown): Handle | null {
  if (typeof out === "function") return { unmount: out as () => void };
  if (out && typeof out === "object" && typeof (out as Handle).unmount === "function") {
    const h = out as Handle;
    return { unmount: () => h.unmount(), update: typeof h.update === "function" ? (p) => h.update?.(p) : undefined };
  }
  return null;
}

const modules = new Map<string, Promise<Module>>();

function load(url: string): Promise<Module> {
  let m = modules.get(url);
  if (!m) {
    m = import(/* @vite-ignore */ url) as Promise<Module>;
    modules.set(url, m);
  }
  return m;
}

/** What every slot and field type gets, besides its own props. */
export function useDeskApi() {
  const router = useRouter();
  return {
    navigate: (href: string) => void router.navigate({ href }),
    toast: (message: string) => toast(message),
    request: (path: string, options?: Parameters<typeof request>[1]) => request<unknown>(path, options),
  };
}

/** Mount one module; pass new props on as they change. A module that fails shows nothing. */
export function PluginMount({ entry, origin, props, className }: { entry: UiEntry; origin: string | null; props: object; className?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const handle = useRef<Handle | null>(null);
  const latest = useRef(props);
  latest.current = props;

  useEffect(() => {
    let cancelled = false;
    const url = entryUrl(origin, entry);
    load(url)
      .then((mod) => {
        if (cancelled || !ref.current) return;
        if (typeof mod.mount !== "function") throw new Error("it doesn't export mount(element, props)");
        const el = ref.current;
        const out = mod.mount(el, latest.current);
        const h = handleOf(out);
        if (!h) {
          el.replaceChildren();
          throw new Error("mount(element, props) must return an unmount function, or { update, unmount }");
        }
        handle.current = h;
      })
      .catch((e: unknown) => console.warn(`${entry.plugin}: ${entry.kind} ${entry.key} didn't load:`, e));
    return () => {
      cancelled = true;
      try {
        handle.current?.unmount();
      } catch (e) {
        console.warn(e);
      }
      handle.current = null;
      ref.current?.replaceChildren();
    };
  }, [entry, origin]);

  useEffect(() => {
    try {
      handle.current?.update?.(props);
    } catch (e) {
      console.warn(e);
    }
  }, [props]);

  return <div ref={ref} className={className} data-plugin={entry.plugin} />;
}

export function usePluginUi(kind: "slot" | "fieldtype") {
  const { data } = useQuery(pluginUiQuery);
  return { entries: (data?.data ?? []).filter((e) => e.kind === kind), origin: data?.origin ?? null };
}

/** Every trusted plugin's module for `name`, side by side. */
export function PluginSlot({ name, props, className }: { name: string; props: object; className?: string }) {
  const { entries, origin } = usePluginUi("slot");
  const desk = useDeskApi();
  const mine = entries.filter((e) => e.key === name);
  if (mine.length === 0) return null;
  return (
    <div className={cn("contents", className)}>
      {mine.map((e) => (
        <PluginMount key={`${e.plugin}/${e.key}`} entry={e} origin={origin} props={{ ...props, ...desk }} />
      ))}
    </div>
  );
}

/** The trusted field type a field's `widget` (`<namespace>.<name>`) names, if any. */
export function findFieldType(entries: UiEntry[], widget: string | null | undefined): UiEntry | null {
  if (!widget) return null;
  const [ns, name] = widget.split(".", 2);
  return entries.find((e) => e.kind === "fieldtype" && e.namespace === ns && e.key === name) ?? null;
}
