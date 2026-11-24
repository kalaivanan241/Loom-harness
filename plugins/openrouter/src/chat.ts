// OpenAI-compatible chat completions for llm.provider.<name>. The same file
// is in plugins/openrouter and plugins/deepinfra (a plugin builds only from
// its own folder); example_plugins.rs checks the two copies match.

import type { LlmBlock, LlmMessage, LlmRequest, LlmResponse } from "@loom/plugin-sdk";

/** Reasoning a provider returned with an answer, sent back with it on the next call. */
export interface ReasoningBlock {
  type: "reasoning";
  details: unknown[];
}

interface ChatToolCall {
  id?: string;
  type?: string;
  function?: { name?: string; arguments?: string };
}

interface ChatMessage {
  role: "system" | "user" | "assistant" | "tool";
  content: string | null;
  tool_calls?: ChatToolCall[];
  tool_call_id?: string;
  reasoning_details?: unknown[];
}

export interface ChatResponse {
  choices?: {
    message?: { content?: string | null; tool_calls?: ChatToolCall[]; reasoning_details?: unknown[] };
    finish_reason?: string | null;
    error?: { message?: string };
  }[];
  usage?: { prompt_tokens?: number; completion_tokens?: number };
  error?: { message?: string; code?: unknown; type?: string } | string;
  detail?: unknown;
}

export class ProviderError extends Error {
  constructor(message: string, readonly status: number) {
    super(message);
    this.name = "ProviderError";
  }
}

type Block = LlmBlock | ReasoningBlock | { type: string; [k: string]: unknown };

function blocks(content: LlmMessage["content"]): Block[] {
  return typeof content === "string" ? [{ type: "text", text: content }] : (content as Block[]);
}

function text(bs: Block[]): string {
  return bs
    .filter((b): b is { type: "text"; text: string } => b.type === "text")
    .map((b) => b.text)
    .join("\n\n");
}

/** Loom's messages as chat messages: tool results become `tool` messages, tool uses `tool_calls`. */
export function toChat(req: LlmRequest): ChatMessage[] {
  const out: ChatMessage[] = [];
  if (req.system) out.push({ role: "system", content: req.system });
  for (const m of req.messages) {
    const bs = blocks(m.content);
    if (m.role === "assistant") {
      const msg: ChatMessage = { role: "assistant", content: text(bs) || null };
      const calls = bs.filter((b): b is Extract<LlmBlock, { type: "tool_use" }> => b.type === "tool_use");
      if (calls.length > 0) {
        msg.tool_calls = calls.map((c) => ({
          id: c.id,
          type: "function",
          function: { name: c.name, arguments: JSON.stringify(c.input ?? {}) },
        }));
      }
      const reasoning = bs.filter((b): b is ReasoningBlock => b.type === "reasoning");
      if (reasoning.length > 0) msg.reasoning_details = reasoning.flatMap((r) => r.details);
      out.push(msg);
    } else {
      // Tool results answer the previous assistant message, so they go first.
      for (const b of bs) {
        if (b.type !== "tool_result") continue;
        const r = b as Extract<LlmBlock, { type: "tool_result" }>;
        out.push({ role: "tool", tool_call_id: r.tool_use_id, content: r.is_error ? `Error: ${r.content}` : r.content });
      }
      const t = text(bs);
      if (t) out.push({ role: "user", content: t });
    }
  }
  return out;
}

export function chatBody(req: LlmRequest, model: string): Record<string, unknown> {
  const body: Record<string, unknown> = { model, max_tokens: req.maxTokens, messages: toChat(req) };
  if (req.tools.length > 0) {
    body.tools = req.tools.map((t) => ({
      type: "function",
      function: { name: t.name, description: t.description, parameters: t.input_schema ?? { type: "object", properties: {} } },
    }));
  }
  return body;
}

function stopReason(finish: string | null | undefined, calledTools: boolean): string {
  if (calledTools) return "tool_use";
  switch (finish) {
    case "length":
      return "max_tokens";
    case "content_filter":
      return "refusal";
    case "stop":
    case null:
    case undefined:
      return "end_turn";
    default:
      return finish;
  }
}

function errorText(json: ChatResponse | null, body: string | null | undefined): string {
  const e = json?.error;
  if (typeof e === "string") return e;
  if (e?.message) return e.message;
  if (json?.detail !== undefined) return typeof json.detail === "string" ? json.detail : JSON.stringify(json.detail);
  return (body ?? "").slice(0, 200);
}

/** The answer in Loom's form, or a ProviderError naming what the provider said. */
export function fromChat(
  provider: string,
  res: { ok: boolean; status: number; json: unknown; body?: string | null },
): LlmResponse {
  const json = res.json as ChatResponse | null;
  if (!res.ok) throw new ProviderError(`${provider} answered ${res.status}: ${errorText(json, res.body)}`, res.status);
  const choice = json?.choices?.[0];
  if (!choice) throw new ProviderError(`${provider} sent no answer: ${errorText(json, res.body)}`, res.status);
  if (choice.finish_reason === "error" || choice.error) {
    throw new ProviderError(`${provider} failed: ${choice.error?.message ?? "the model returned an error"}`, res.status);
  }

  const msg = choice.message ?? {};
  const content: Block[] = [];
  if (msg.reasoning_details?.length) content.push({ type: "reasoning", details: msg.reasoning_details });
  if (msg.content) content.push({ type: "text", text: msg.content });
  (msg.tool_calls ?? []).forEach((c, i) => {
    const raw = c.function?.arguments ?? "";
    let input: unknown;
    try {
      input = raw.trim() === "" ? {} : JSON.parse(raw);
    } catch {
      // The tool rejects it and the model sees why.
      input = raw;
    }
    content.push({ type: "tool_use", id: c.id || `call_${i}`, name: c.function?.name ?? "", input });
  });

  return {
    content: content as LlmBlock[],
    stopReason: stopReason(choice.finish_reason, (msg.tool_calls ?? []).length > 0),
    usage: { inputTokens: json?.usage?.prompt_tokens ?? 0, outputTokens: json?.usage?.completion_tokens ?? 0 },
  };
}
