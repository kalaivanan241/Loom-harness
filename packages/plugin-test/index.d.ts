// @loom/plugin-test: tests for a Loom plugin. `loom plugin test` (and a
// changeset's "Run tests") runs them inside Loom's own plugin runtime,
// against a temporary copy of the site's schema, with the plugin installed
// and its approved permissions, so they exercise the real host.

import type { Doc, DocChanges, DocTypeName, HookEvent, LlmBlock, LlmMessage, NewDoc, Settings } from "@loom/plugin-sdk";

export declare function describe(name: string, body: () => void): void;
export declare function it(name: string, body: (t: TestContext) => unknown): void;
export declare function expect<V>(actual: V): Expectation<V>;

export interface Expectation<V> {
  /** `===`. */
  toBe(expected: V): void;
  /** Deep equality, as JSON. */
  toEqual(expected: unknown): void;
  /** Every key of `expected` matches (deeply). */
  toMatchObject(expected: Record<string, unknown>): void;
  toBeNull(): void;
  toBeTruthy(): void;
  toBeFalsy(): void;
  /** A string containing, or an array including, `item`. */
  toContain(item: unknown): void;
  toBeGreaterThan(n: number): void;
  /** For a function: calling it throws, with `text` in the message. */
  toThrow(text?: string): void;
  readonly not: Expectation<V>;
  /** For a promise: it rejects, with `text` in the message. */
  readonly rejects: { toThrow(text?: string): Promise<void> };
}

export interface MockResponse {
  status?: number;
  headers?: Record<string, string>;
  /** A string as is; anything else as JSON. */
  body?: unknown;
}

export interface MockLlmReply {
  content: LlmBlock[];
  /** "tool_use" to have the tool_use blocks run; "end_turn" to finish. */
  stopReason: string;
  usage?: { inputTokens: number; outputTokens: number };
}
export interface Response {
  status: number;
  headers: Record<string, string>;
  body: unknown;
}

export interface TestContext {
  /** Act as `user` with `roles` (tests start as Administrator). */
  as(user: string, roles?: string[]): TestContext;
  /** Save a document through Loom: every hook runs, the plugin's included. */
  insert<T extends DocTypeName>(doc: NewDoc<T> & { doctype: T }): Promise<Doc<T>>;
  /** Documents as Administrator sees them, newest first. */
  list<T extends DocTypeName>(doctype: T, options?: { filters?: Record<string, unknown>; limit?: number }): Promise<Doc<T>[]>;
  /** Run the plugin's hooks for `event` on `doc` without saving anything; returns the doc with their changes. */
  fire<T extends DocTypeName>(doctype: T, event: HookEvent, doc: DocChanges<T>): Promise<Doc<T>>;
  /** Call one of the plugin's routes (`path` relative to its namespace). */
  request(method: string, path: string, options?: { body?: unknown; headers?: Record<string, string> }): Promise<Response>;
  /** Call one of the plugin's ai.tools as the assistant would, as this user. */
  callTool(name: string, input?: Record<string, unknown>): Promise<unknown>;
  /** Call a method of a service this plugin provides, as another plugin would, as this user. */
  callService(key: string, method: string, ...args: unknown[]): Promise<unknown>;
  /** Run one of the plugin's job handlers now. */
  runJob(name: string, payload?: unknown): Promise<void>;
  /** Move the clock on ("30m", "2h", "1d"): schedules that fall due run, then every queued job of the plugin that is due. Returns how many jobs ran. */
  advance(duration: string): Promise<number>;
  /** Set the plugin's secrets for the rest of this test. */
  secrets(values: Record<string, string>): Promise<void>;
  /** Save the plugin's settings for the rest of this test: its setup runs again with them, as when they're saved in the desk. Tests start with none. */
  settings(values: Partial<Settings>): Promise<void>;
  /**
   * Answer the plugin's requests to `host` with these responses in turn
   * (the last one repeats). Hosts without a mock answer 404; nothing in a
   * test reaches the network.
   */
  mockHttp(host: string, responses: MockResponse | MockResponse[]): Promise<void>;
  /** Emails this plugin queued (ctx.email.send), oldest first. Nothing is sent. */
  emails(): Promise<{ to: string[]; cc: string[]; bcc: string[]; subject: string; text: string | null; html: string | null; replyTo: string | null }[]>;
  /** In-app notifications (ctx.notify.send), oldest first. */
  notifications(): Promise<{ to: string; title: string; body: string; link: string | null }[]>;
  /**
   * Answer ctx.llm.run with these model replies in turn (the last one
   * repeats), instead of a provider. A string is a text answer; a
   * `MockLlmReply` can call the plugin's tools, which then really run.
   */
  mockLlm(replies: string | MockLlmReply | (string | MockLlmReply)[]): Promise<void>;
  /** What the model was sent on each call (system prompt, messages with tool results, tools). */
  llmRequests(): Promise<{ system: string | null; messages: LlmMessage[]; tools: { name: string; description: string; input_schema: unknown }[] }[]>;
  /** HMAC-SHA256 of `text` with `key`, as hex: to sign a test's webhook bodies as the sender would. */
  hmacSha256(key: string, text: string): Promise<string>;
  /** The requests the plugin sent, in order. */
  httpRequests(): Promise<{ method: string; url: string; headers: Record<string, string>; body: string }[]>;
  /** What the plugin registered. */
  registrations(): Promise<{ kind: string; key: string }[]>;
  /** The host calls the plugin made in this test, in order. */
  calls(): Promise<{ service: string; method: string }[]>;
}
