import { queryOptions } from "@tanstack/react-query";
import { streamAgentEvents, type AgentEvent, type StoredMessage } from "@/lib/api/assistant";
import { request } from "@/lib/api/client";

export interface StudioSessionRow {
  id: string;
  title: string;
  status: "open" | "closed" | "failed";
  plugin: string | null;
  real_sample: boolean;
  created: string;
  last_active: string;
}

export interface StudioSession extends StudioSessionRow {
  doctypes: { name: string; rows: number }[];
  approved_hosts: string[];
  fake_secrets: number;
}

export interface StudioFile {
  path: string;
  bytes: number;
  modified: string;
}

export interface BuildError {
  file?: string;
  line?: number;
  col?: number;
  code: string;
  message: string;
}

export interface BuildResult {
  ok: boolean;
  errors: BuildError[];
  outputs: string[];
  ms: number;
}

export interface TestReport {
  tests: { name: string; passed: boolean; message?: string | null; ms?: number }[];
  covered: string[];
  not_covered: string[];
  error: string | null;
}

export interface HostCall {
  call: string;
  args: string;
  outcome: string;
  permission?: string | null;
  message?: string;
  at: string;
}

export interface Inspection {
  plugin: string | null;
  services: {
    plugin: string;
    version: string;
    active: boolean;
    waiting_for: string[];
    error: string | null;
    requires: string[] | null;
    provides: string[] | null;
  }[];
  registrations: { kind: string; key: string; detail: unknown }[];
  calls: HostCall[];
  logs: { level: string; message: string; fields: unknown; user: string; created: string }[];
  usage: Record<string, number> | null;
  http: { method: string; url: string }[];
  tests: TestReport | null;
}

export type Simulation =
  | { kind: "event"; doctype: string; event: string; doc: Record<string, unknown>; as?: Person }
  | { kind: "insert"; doctype: string; doc: Record<string, unknown>; as?: Person }
  | { kind: "update"; doctype: string; name: string; changes: Record<string, unknown>; as?: Person }
  | { kind: "route"; method: string; path: string; body?: unknown; headers?: Record<string, string>; as?: Person }
  | { kind: "job"; name: string; payload?: unknown }
  | { kind: "time"; advance: string };

export interface Person {
  user: string;
  roles: string[];
}

export interface SimulationResult {
  ok: boolean;
  result?: unknown;
  error?: string;
  calls: HostCall[];
}

export interface DryRun {
  days: number;
  /** Hours of the week it got through. */
  hours: number;
  /** Why it stopped before the week was out. */
  stopped: string | null;
  /** How much of the week it covered (100 unless it stopped). */
  covered_percent: number;
  resaved: Record<string, number>;
  save_errors: string[];
  jobs_per_day: number[];
  created: Record<string, number>;
  changed: Record<string, number>;
  deleted: Record<string, number>;
  changes: { doctype: string; id: string; fields: string[] }[];
  emails: number;
  email_examples: { to: string[]; subject: string }[];
  notifications: number;
  notification_examples: { to: string; title: string }[];
  http_requests: number;
  http_examples: { method: string; url: string }[];
  failed_jobs: { job: string; error: string | null; attempts: number }[];
  logs: Record<string, number>;
  usage: Record<string, number> | null;
  error: string | null;
  summary: string;
}

export interface Proposed {
  changeset: string;
  title: string;
  diff: string;
  flags: string[];
  tests_passed: boolean;
  tests: number;
  covered: string[];
  dry_run: DryRun;
}

export interface Proposal {
  changeset: string;
  session: string;
  plugin: string;
  version: string;
  test_report: TestReport;
  dry_run: DryRun;
  created: string;
}

export interface EditorTypes {
  sdk: string;
  test: string;
  site: string;
  manifest_schema: unknown;
}

const enc = encodeURIComponent;
const base = (id: string) => `/api/studio/${enc(id)}`;
const filePath = (id: string, path: string) => `${base(id)}/files/${path.split("/").map(enc).join("/")}`;

export const studioKeys = {
  sessions: ["studio", "sessions"] as const,
  session: (id: string) => ["studio", id] as const,
  files: (id: string) => ["studio", id, "files"] as const,
  file: (id: string, path: string) => ["studio", id, "file", path] as const,
  inspect: (id: string) => ["studio", id, "inspect"] as const,
  types: (id: string) => ["studio", id, "types"] as const,
  installed: (id: string) => ["studio", id, "installed"] as const,
  events: (id: string) => ["studio", id, "events"] as const,
  messages: (id: string) => ["studio", id, "messages"] as const,
  proposal: (changeset: string) => ["studio", "proposal", changeset] as const,
};

export const studioApi = {
  sessions: async () => (await request<{ data: StudioSessionRow[] }>("/api/studio/sessions")).data,
  open: async (options: { title: string; plugin?: string | null; real_sample?: boolean }) =>
    (await request<{ id: string }>("/api/studio/sessions", { method: "POST", body: options })).id,
  session: (id: string) => request<StudioSession>(base(id)),
  close: (id: string) => request<unknown>(base(id), { method: "DELETE" }),
  approveHost: (id: string, host: string) => request<{ approved: string }>(`${base(id)}/http`, { method: "POST", body: { host } }),
  events: async (id: string) =>
    (await request<{ data: { kind: string; user: string; detail: unknown; created: string }[] }>(`${base(id)}/events`)).data,

  files: async (id: string) => (await request<{ data: StudioFile[] }>(`${base(id)}/files`)).data,
  read: async (id: string, path: string) => (await request<{ path: string; content: string }>(filePath(id, path))).content,
  write: (id: string, path: string, content: string) => request<unknown>(filePath(id, path), { method: "PUT", body: { content } }),
  remove: (id: string, path: string) => request<unknown>(filePath(id, path), { method: "DELETE" }),

  build: (id: string) => request<BuildResult>(`${base(id)}/build`, { method: "POST" }),
  load: (id: string) => request<{ loaded: boolean; plugin: string; error: string | null }>(`${base(id)}/load`, { method: "POST" }),
  tests: (id: string) => request<TestReport>(`${base(id)}/tests`, { method: "POST" }),
  inspect: (id: string) => request<Inspection>(`${base(id)}/inspect`),
  simulate: (id: string, sim: Simulation) => request<SimulationResult>(`${base(id)}/simulate`, { method: "POST", body: sim }),
  run: (id: string, code: string) =>
    request<SimulationResult & { truncated?: string }>(`${base(id)}/run`, { method: "POST", body: { code } }),
  propose: (id: string, title?: string) => request<Proposed>(`${base(id)}/propose`, { method: "POST", body: { title } }),
  proposal: (changeset: string) => request<Proposal>(`/api/studio/proposals/${enc(changeset)}`),
  types: (id: string) => request<EditorTypes>(`${base(id)}/types`),
  installed: (id: string) => request<{ plugin: string; version: string; files: Record<string, string> }>(`${base(id)}/installed`),

  messages: async (id: string) => (await request<{ messages: StoredMessage[] }>(`${base(id)}/messages`)).messages,
  send: (id: string, content: string, onEvent: (e: AgentEvent) => void, signal?: AbortSignal) =>
    streamAgentEvents(`${base(id)}/messages`, { content }, onEvent, signal),
};

export const sessionsQuery = queryOptions({ queryKey: studioKeys.sessions, queryFn: studioApi.sessions });
