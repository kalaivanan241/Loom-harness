// @loom/plugin-ui: what a plugin's page or widget uses to talk to the desk.
// The page runs in a sandboxed iframe with no network access of its own:
// data comes through the desk, as the person using it, within the plugin's
// permissions.

import type { DocTypeName, Doc, Filters, ListOptions } from "@loom/plugin-sdk";

export interface PageContext {
  /** The person using the desk. */
  user: string;
  plugin: string;
  namespace: string;
  kind: "page" | "widget";
  /** The page's route or the widget's name. */
  key: string;
  /** For a page: the rest of the desk path after its route ("" or "/42"). */
  path: string;
  /** The desk URL's query string, as an object. */
  query: Record<string, string>;
}

export interface Theme {
  mode: "light" | "dark";
  /** The desk's CSS variables (`--background`, `--primary`, `--radius`, …). */
  vars: Record<string, string>;
}

export interface BridgeError extends Error {
  /** "PermissionDenied", "NotFound", "ValidationError", … */
  name: string;
}

export interface Loom {
  readonly context: PageContext;
  readonly theme: Theme;
  /**
   * Read documents of the DocTypes in the plugin's `ui:read:<DocType>`
   * permissions, as the person using the desk within the plugin's grant.
   * To change data, call one of the plugin's routes with `api`.
   */
  docs: {
    get<T extends DocTypeName>(doctype: T, name: string): Promise<Doc<T> | null>;
    list<T extends DocTypeName>(doctype: T, options?: ListOptions<T>): Promise<Doc<T>[]>;
    count<T extends DocTypeName>(doctype: T, filters?: Filters<T>): Promise<number>;
  };
  /** The plugin's own routes (ctx.api), as the person using the desk. */
  api: {
    get<R = unknown>(path: string, query?: Record<string, string>): Promise<R>;
    post<R = unknown>(path: string, body?: unknown): Promise<R>;
    put<R = unknown>(path: string, body?: unknown): Promise<R>;
    patch<R = unknown>(path: string, body?: unknown): Promise<R>;
    delete<R = unknown>(path: string): Promise<R>;
  };
  /** Messages on the plugin's topics (ctx.realtime.publish). Returns a stop function. */
  listen(topic: string, handler: (payload: unknown) => void): () => void;
  /**
   * Open a desk page ("/app/..."). A page must never load another document
   * in its own frame (navigate, reload, submit a form): the desk takes that
   * as the page leaving the plugin's files and disables the plugin.
   */
  navigate(href: string): void;
  toast(message: string, options?: { kind?: "info" | "success" | "error" }): void;
  /** The desk changed theme; the CSS variables are already applied. */
  onThemeChange(handler: (theme: Theme) => void): () => void;
}

export interface ConnectOptions {
  /** Apply the desk's theme variables and base styles to this document (default true). */
  applyTheme?: boolean;
  /** Milliseconds to wait for the desk (default 10,000). */
  timeout?: number;
}

/** Connect to the desk. Resolves once it has handed over the bridge. */
export function connect(options?: ConnectOptions): Promise<Loom>;
