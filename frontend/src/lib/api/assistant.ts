import { ApiError, request } from "./client";

export interface ChangesetView {
  name: string;
  title: string;
  status: "Draft" | "Approved" | "Applied" | "Rolled Back" | "Rejected";
  operations: Array<Record<string, unknown> & { op: string }>;
  diff: string;
  migration_preview: string;
  destructive: boolean;
  test_results: Array<{ script: string; name: string; passed: boolean; message: string }>;
  tests_passed: boolean;
  has_tests: boolean;
  proposed_by: string;
  approved_by: string | null;
  session: string | null;
  apps: string[];
}

export interface AssistantStatus {
  enabled: boolean;
  model: string | null;
  reason: string | null;
}

/** One block of a stored conversation message (Anthropic shape). */
export type ContentBlock =
  | { type: "text"; text: string }
  | { type: "tool_use"; id: string; name: string; input: unknown }
  | { type: "tool_result"; tool_use_id: string; content: string; is_error?: boolean };

export interface StoredMessage {
  role: "user" | "assistant";
  content: ContentBlock[];
  /** When it was sent (stored messages). */
  created?: string;
}

/** A changeset a conversation proposed, with its status now. */
export interface SessionChangeset {
  name: string;
  title: string;
  status: ChangesetView["status"];
}

/** A conversation as the history lists it. */
export interface SessionRow {
  id: string;
  title: string;
  owner: string;
  created: string;
  modified: string;
  archived: boolean;
  /** A message is being worked on (it goes on with the panel closed). */
  working: boolean;
  /** Why the last message stopped, if something stopped it. */
  last_error: string | null;
  model: string;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number;
  tool_calls: number;
  /** The first message. */
  preview: string | null;
  changesets: SessionChangeset[];
}

export interface SessionDetail extends SessionRow {
  messages: StoredMessage[];
}

export interface SessionQuery {
  q?: string;
  archived?: boolean;
  /** `all`: everyone's (System Managers). */
  scope?: "mine" | "all";
}

export const assistantKeys = {
  sessions: ["assistant-sessions"] as const,
  list: (query: SessionQuery) => ["assistant-sessions", query] as const,
  session: (id: string) => ["assistant-session", id] as const,
};

/** Streamed while the assistant works. */
export type AgentEvent =
  | { type: "text"; delta: string }
  | { type: "tool_call"; id: string; name: string; input: unknown }
  | { type: "tool_result"; id: string; name: string; ok: boolean; result: unknown }
  | { type: "changeset"; name: string }
  | { type: "usage"; input_tokens: number; output_tokens: number; cost_usd: number; tool_calls: number }
  | { type: "applied"; changeset: string; route: string | null }
  | { type: "error"; message: string }
  | { type: "done" };

const enc = encodeURIComponent;

/** POST `body` to `url` and call `onEvent` for each server-sent agent event,
 * until the stream ends. */
export async function streamAgentEvents(
  url: string,
  body: unknown,
  onEvent: (e: AgentEvent) => void,
  signal?: AbortSignal,
) {
  const res = await fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json", Accept: "text/event-stream" },
    credentials: "include",
    body: JSON.stringify(body),
    signal,
  });
  if (!res.ok || !res.body) {
    let message = res.statusText;
    try {
      message = ((await res.json()) as { error?: string }).error ?? message;
    } catch {
      // not JSON
    }
    throw new ApiError(message, res.status, "AssistantError");
  }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buf = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buf += decoder.decode(value, { stream: true });
    let end: number;
    while ((end = buf.indexOf("\n\n")) >= 0) {
      const chunk = buf.slice(0, end);
      buf = buf.slice(end + 2);
      const data = chunk
        .split("\n")
        .filter((l) => l.startsWith("data:"))
        .map((l) => l.slice(5).trim())
        .join("");
      if (!data) continue;
      try {
        onEvent(JSON.parse(data) as AgentEvent);
      } catch {
        // ignore malformed events
      }
    }
  }
}


export const assistantApi = {
  status: async () => (await request<{ data: AssistantStatus }>("/api/assistant/status")).data,
  createSession: async (title = "") =>
    (await request<{ data: { id: string } }>("/api/assistant/sessions", { method: "POST", body: { title } })).data.id,
  sessions: async ({ q, archived, scope }: SessionQuery = {}) =>
    (
      await request<{ data: SessionRow[] }>("/api/assistant/sessions", {
        query: { q: q || undefined, archived: archived ? "true" : undefined, scope: scope === "all" ? "all" : undefined },
      })
    ).data,
  session: async (id: string) => (await request<{ data: SessionDetail }>(`/api/assistant/sessions/${enc(id)}`)).data,
  /** Rename or (un)archive. */
  updateSession: async (id: string, patch: { title?: string; archived?: boolean }) =>
    (await request<{ data: SessionRow }>(`/api/assistant/sessions/${enc(id)}`, { method: "PATCH", body: patch })).data,

  /** Send a message and call `onEvent` for each streamed event. */
  send: (id: string, content: string, onEvent: (e: AgentEvent) => void, signal?: AbortSignal) =>
    streamAgentEvents(`/api/assistant/sessions/${enc(id)}/messages`, { content }, onEvent, signal),
};

export const changesetApi = {
  get: async (name: string) => (await request<{ data: ChangesetView }>(`/api/changeset/${enc(name)}`)).data,
  test: async (name: string) =>
    (await request<{ data: ChangesetView }>(`/api/changeset/${enc(name)}/test`, { method: "POST" })).data,
  approve: async (name: string) =>
    (await request<{ data: ChangesetView }>(`/api/changeset/${enc(name)}/approve`, { method: "POST" })).data,
  reject: async (name: string) =>
    (await request<{ data: ChangesetView }>(`/api/changeset/${enc(name)}/reject`, { method: "POST" })).data,
  apply: async (name: string, confirmDestructive: boolean) =>
    (
      await request<{ data: ChangesetView }>(`/api/changeset/${enc(name)}/apply`, {
        method: "POST",
        body: { confirm_destructive: confirmDestructive },
      })
    ).data,
  rollback: async (name: string, confirmDestructive: boolean) =>
    (
      await request<{ data: ChangesetView; rollback_destructive: string[] }>(`/api/changeset/${enc(name)}/rollback`, {
        method: "POST",
        body: { confirm_destructive: confirmDestructive },
      })
    ).data,
  /** A rolled-back or rejected changeset's changes, in a new draft. */
  draftAgain: async (name: string) =>
    (await request<{ data: ChangesetView }>(`/api/changeset/${enc(name)}/draft-again`, { method: "POST" })).data,
  setOperations: async (name: string, operations: unknown[]) =>
    (
      await request<{ data: ChangesetView }>(`/api/changeset/${enc(name)}/operations`, {
        method: "PUT",
        body: { operations },
      })
    ).data,
};

/** Under the Changeset DocType's keys, so realtime events refresh it. */
export const changesetKeys = {
  one: (name: string) => ["doc", "Changeset", "one", name, "review"] as const,
};
