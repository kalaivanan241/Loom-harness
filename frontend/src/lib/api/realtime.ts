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

/** Keeps one WebSocket open (reconnecting with backoff) and turns
 * `doc_update` events into query invalidations. */
export class Realtime {
  private ws: WebSocket | null = null;
  private retry = 1000;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private stopped = true;
  private listeners = new Set<Listener>();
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
    };
    this.ws.onmessage = (event) => {
      try {
        const msg = JSON.parse(String(event.data)) as { event?: string; data?: unknown };
        if (msg.event === "doc_update" && (msg.data as DocUpdate | undefined)?.doctype) this.handle(msg.data as DocUpdate);
        if (msg.event === "notification") this.notify(msg.data as { subject?: string; message?: string });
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
