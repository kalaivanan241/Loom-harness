import { useQueryClient } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { ApiError, request } from "@/lib/api/client";
import { useRealtime } from "@/lib/api/realtime-context";
import { cn } from "@/lib/utils";
import { entryUrl, type UiEntry } from "./ui-api";

/** The desk's design tokens, sent to pages so they look like the desk. */
const THEME_VARS = [
  "--radius", "--background", "--foreground", "--card", "--card-foreground", "--popover", "--popover-foreground",
  "--primary", "--primary-foreground", "--secondary", "--secondary-foreground", "--muted", "--muted-foreground",
  "--accent", "--accent-foreground", "--destructive", "--border", "--input", "--ring",
  "--chart-1", "--chart-2", "--chart-3", "--chart-4", "--chart-5", "--chart-error", "--chart-warning", "--font-sans",
];

export function currentTheme() {
  const root = document.documentElement;
  const style = getComputedStyle(root);
  const vars: Record<string, string> = {};
  for (const name of THEME_VARS) {
    const v = style.getPropertyValue(name).trim();
    if (v) vars[name] = v;
  }
  return { mode: root.classList.contains("dark") ? "dark" : "light", vars } as const;
}

type Message =
  | { id: number; op: "call"; service: "docs"; method: "get" | "list" | "count"; args: unknown[] }
  | { id: number; op: "api"; method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE"; path: string; body?: unknown; query?: Record<string, string> }
  | { op: "listen" | "unlisten"; topic: string }
  | { op: "navigate"; href: string }
  | { op: "toast"; message: string; kind: "info" | "success" | "error" };

const TOPIC = /^[a-z0-9._-]{1,64}$/;
const PATH = /^\/[A-Za-z0-9/_.:-]*$/;

/** What a page sent, if it is something the bridge does; anything else is dropped. */
export function parseMessage(m: unknown): Message | null {
  if (!m || typeof m !== "object") return null;
  const o = m as Record<string, unknown>;
  const id = typeof o.id === "number" ? o.id : null;
  switch (o.op) {
    case "call":
      // Reads only; the server also checks the plugin's ui:read permissions.
      return id !== null && o.service === "docs" && ["get", "list", "count"].includes(o.method as string) && Array.isArray(o.args)
        ? { id, op: "call", service: "docs", method: o.method as "get", args: o.args }
        : null;
    case "api": {
      const ok =
        id !== null &&
        typeof o.path === "string" &&
        PATH.test(o.path) &&
        !o.path.split("/").includes("..") &&
        ["GET", "POST", "PUT", "PATCH", "DELETE"].includes(o.method as string);
      if (!ok) return null;
      const query = o.query && typeof o.query === "object" ? (o.query as Record<string, string>) : undefined;
      return { id, op: "api", method: o.method as "GET", path: o.path as string, body: o.body, query };
    }
    case "listen":
    case "unlisten":
      return typeof o.topic === "string" && TOPIC.test(o.topic) ? { op: o.op, topic: o.topic } : null;
    case "navigate":
      return typeof o.href === "string" && /^\/app(\/|$|\?)/.test(o.href) ? { op: "navigate", href: o.href } : null;
    case "toast":
      return typeof o.message === "string"
        ? { op: "toast", message: o.message.slice(0, 300), kind: o.kind === "success" || o.kind === "error" ? o.kind : "info" }
        : null;
    default:
      return null;
  }
}

/**
 * A plugin's page or widget: its HTML in an iframe sandboxed with
 * allow-scripts only (an opaque origin: no cookies, no access to the desk,
 * no forms, popups or top-level navigation), connected to the desk by a
 * MessageChannel. Data reads go to the server as the person using the
 * desk, within the plugin's ui:read permissions. If the frame loads a
 * second document (the page navigated away, or reloaded), the frame is
 * removed and the plugin disabled: that page could be anything now.
 */
export function PluginFrame({
  entry,
  origin,
  path = "",
  className,
}: {
  entry: UiEntry;
  origin: string | null;
  path?: string;
  className?: string;
}) {
  const frame = useRef<HTMLIFrameElement>(null);
  const router = useRouter();
  const realtime = useRealtime();
  const qc = useQueryClient();
  const [left, setLeft] = useState(false);
  const loads = useRef(0);

  const leaveDetected = () => {
    if (left) return;
    setLeft(true);
    void request(`/api/plugins/${encodeURIComponent(entry.plugin)}/navigated`, { method: "POST", body: { key: entry.key } })
      .catch(() => undefined)
      .finally(() => {
        void qc.invalidateQueries({ queryKey: ["plugin-ui"] });
        void qc.invalidateQueries({ queryKey: ["plugins"] });
      });
  };

  useEffect(() => {
    const win = () => frame.current?.contentWindow;
    let port: MessagePort | null = null;
    const listening = new Map<string, () => void>();
    const reply = (id: number, out: { ok: true; data: unknown } | { ok: false; error: { name: string; message: string } }) =>
      port?.postMessage({ id, ...out });
    const failure = (e: unknown) => ({
      ok: false as const,
      error: e instanceof ApiError ? { name: e.errorType, message: e.message } : { name: "Error", message: String(e) },
    });

    const handle = async (m: Message) => {
      switch (m.op) {
        case "call":
          try {
            const res = await request<{ data: unknown }>(`/api/plugins/${encodeURIComponent(entry.plugin)}/bridge`, {
              method: "POST",
              body: { service: m.service, method: m.method, args: m.args },
            });
            reply(m.id, { ok: true, data: res.data });
          } catch (e) {
            reply(m.id, failure(e));
          }
          break;
        case "api":
          try {
            const data = await request<unknown>(`/api/p/${encodeURIComponent(entry.namespace)}${m.path}`, {
              method: m.method,
              body: m.method === "GET" ? undefined : m.body,
              query: m.query,
            });
            reply(m.id, { ok: true, data });
          } catch (e) {
            reply(m.id, failure(e));
          }
          break;
        case "listen":
          if (!listening.has(m.topic) && realtime) {
            const full = `plugin:${entry.namespace}:${m.topic}`;
            listening.set(m.topic, realtime.listen(full, (payload) => port?.postMessage({ event: "realtime", topic: m.topic, payload })));
          }
          break;
        case "unlisten":
          listening.get(m.topic)?.();
          listening.delete(m.topic);
          break;
        case "navigate":
          void router.navigate({ href: m.href });
          break;
        case "toast":
          (m.kind === "info" ? toast : toast[m.kind])(m.message);
          break;
      }
    };

    const onMessage = (e: MessageEvent) => {
      if (e.source !== win() || !e.data || e.data.type !== "loom:ready") return;
      if (port) {
        // A second document in the frame: it may not be the plugin's page.
        port.close();
        port = null;
        leaveDetected();
        return;
      }
      const channel = new MessageChannel();
      port = channel.port1;
      port.onmessage = (ev) => {
        const m = parseMessage(ev.data);
        if (m) void handle(m);
        else if (ev.data && typeof ev.data.id === "number") reply(ev.data.id, { ok: false, error: { name: "TypeError", message: "the desk can't do that" } });
      };
      const url = new URL(window.location.href);
      const context = {
        user: "",
        plugin: entry.plugin,
        namespace: entry.namespace,
        kind: entry.kind,
        key: entry.key,
        path,
        query: Object.fromEntries(url.searchParams),
      };
      void request<{ user: string }>("/api/session").then((s) => {
        context.user = s.user;
        win()?.postMessage({ type: "loom:connect", version: 1, context, theme: currentTheme() }, "*", [channel.port2]);
      });
    };
    window.addEventListener("message", onMessage);

    const themeWatch = new MutationObserver(() => port?.postMessage({ event: "theme", theme: currentTheme() }));
    themeWatch.observe(document.documentElement, { attributes: true, attributeFilter: ["class", "style"] });

    return () => {
      window.removeEventListener("message", onMessage);
      themeWatch.disconnect();
      for (const stop of listening.values()) stop();
      port?.close();
    };
  }, [entry, path, router, realtime]);

  if (left) {
    return (
      <div role="alert" className={cn("flex flex-col gap-1 p-4 text-sm", className)}>
        <p className="font-medium">{entry.title} left Loom, so it was closed and its plugin disabled.</p>
        <p className="text-muted-foreground">
          The page loaded something other than the {entry.plugin} plugin's own files. A System Manager can see what happened on the
          plugin's page.
        </p>
      </div>
    );
  }
  return (
    <iframe
      ref={frame}
      title={entry.title}
      src={entryUrl(origin, entry)}
      // Scripts only: no same origin, forms, popups or top-level navigation.
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      onLoad={() => {
        loads.current += 1;
        if (loads.current > 1) leaveDetected();
      }}
      className={cn("w-full border-0 bg-background", className)}
    />
  );
}
