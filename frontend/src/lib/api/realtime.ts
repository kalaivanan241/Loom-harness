import type { QueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { docKeys } from "./keys";

/** A document change broadcast by the server over `/ws`. */
export interface DocUpdate {
  doctype: string;
  name: string;
  action: string;
}

type Listener = (update: DocUpdate) => void;
type TopicListener = (payload: unknown) => void;

/** Keeps one WebSocket open (reconnecting with backoff) and turns
 * `doc_update` events into query invalidations. */
export class Realtime {
  private ws: WebSocket | null = null;
  private retry = 1000;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private stopped = true;
  private listeners = new Set<Listener>();
  /** Plugin topics (`plugin:<namespace>:<topic>`) and who hears them. */
  private topics = new Map<string, Set<TopicListener>>();
  private queryClient: QueryClient;

  constructor(queryClient: QueryClient) {
    this.queryClient = queryClient;
  }

  start() {
    if (!this.stopped) return;
    this.stopped = false;
    this.connect();
  }

  stop() {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.ws?.close();
    this.ws = null;
  }

  subscribe(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /** Hear a plugin's messages on `topic` (ctx.realtime.publish). */
  listen(topic: string, listener: TopicListener): () => void {
    let set = this.topics.get(topic);
    if (!set) {
      set = new Set();
      this.topics.set(topic, set);
      this.send("listen", { topic });
    }
    set.add(listener);
    return () => {
      set.delete(listener);
      if (set.size === 0 && this.topics.get(topic) === set) {
        this.topics.delete(topic);
        this.send("unlisten", { topic });
      }
    };
  }

  private send(event: string, data: unknown) {
    if (this.ws?.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify({ event, data }));
  }

  private connect() {
    const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
    try {
      this.ws = new WebSocket(`${protocol}//${window.location.host}/ws`);
    } catch {
      this.schedule();
      return;
    }
    this.ws.onopen = () => {
      this.retry = 1000;
      for (const topic of this.topics.keys()) this.send("listen", { topic });
    };
    this.ws.onmessage = (event) => {
      try {
        const msg = JSON.parse(String(event.data)) as { event?: string; data?: unknown };
        if (msg.event === "doc_update" && (msg.data as DocUpdate | undefined)?.doctype) this.handle(msg.data as DocUpdate);
        if (msg.event === "notification") this.notify(msg.data as { subject?: string; message?: string });
        // A plugin was enabled, disabled or (un)trusted: reload what the desk shows of plugins,
        // and whether the assistant has a model (it can be a plugin).
        if (msg.event === "plugins_changed") {
          void this.queryClient.invalidateQueries({ queryKey: ["plugin-ui"] });
          void this.queryClient.invalidateQueries({ queryKey: ["plugins"] });
          void this.queryClient.invalidateQueries({ queryKey: ["assistant-status"] });
        }
        if (msg.event === "plugin_event") {
          const { topic, payload } = msg.data as { topic: string; payload: unknown };
          for (const l of this.topics.get(topic) ?? []) l(payload);
        }
      } catch {
        // ignore malformed messages
      }
    };
    this.ws.onclose = () => {
      this.ws = null;
      this.schedule();
    };
  }

  private schedule() {
    if (this.stopped || this.timer) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.connect();
    }, this.retry);
    this.retry = Math.min(this.retry * 2, 30_000);
  }

  /** Someone (a plugin, the circuit breaker) told this person something. */
  private notify(notice: { subject?: string; message?: string }) {
    void this.queryClient.invalidateQueries({ queryKey: ["notifications"] });
    if (notice.subject) toast(notice.subject, { description: notice.message || undefined });
  }

  private handle(update: DocUpdate) {
    // Lists, counts and aggregates of the DocType are stale; so is the doc.
    void this.queryClient.invalidateQueries({
      queryKey: docKeys.all(update.doctype),
      predicate: (q) => q.queryKey[2] !== "one" || q.queryKey[3] === update.name,
    });
    for (const l of this.listeners) l(update);
  }
}
