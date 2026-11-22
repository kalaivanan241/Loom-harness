import { definePlugin, type LlmRequest, type LlmResponse } from "@loom/plugin-sdk";

const API = "https://api.anthropic.com/v1/messages";
const DEFAULT_MODEL = "claude-opus-5-5";
const DEFAULT_EFFORT = "medium";
/** Models that take `fallbacks: "default"`: a declined request is re-run on another model. */
const FALLBACK_MODELS = ["claude-fable-5-1", "claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-5"];

interface Settings {
  model?: string;
  effort?: string;
}

interface Usage {
  input_tokens?: number;
  output_tokens?: number;
  cache_creation_input_tokens?: number;
  cache_read_input_tokens?: number;
}

class AnthropicError extends Error {
  constructor(message: string, readonly status: number) {
    super(message);
    this.name = "AnthropicError";
  }
}

export default definePlugin({
  setup(ctx) {
    const settings = ctx.settings as Settings;

    ctx.provide("llm.provider.anthropic", {
      async complete(req: LlmRequest): Promise<LlmResponse> {
        const key = await ctx.secrets.get("api_key");
        if (!key) {
          throw new AnthropicError("set the API key: loom plugin secret anthropic api_key", 0);
        }
        const model = req.model ?? settings.model ?? DEFAULT_MODEL;
        const fallbacks = FALLBACK_MODELS.includes(model);
        const body: Record<string, unknown> = {
          model,
          max_tokens: req.maxTokens,
          messages: req.messages,
          output_config: { effort: settings.effort ?? DEFAULT_EFFORT },
          // The system prompt and tools repeat on every turn of a run.
          cache_control: { type: "ephemeral" },
        };
        if (req.system) body.system = req.system;
        if (req.tools.length > 0) {
          body.tools = req.tools.map((t) => ({
            name: t.name,
            description: t.description,
            input_schema: t.input_schema ?? { type: "object" },
          }));
        }
        if (fallbacks) body.fallbacks = "default";
        const headers: Record<string, string> = {
          "x-api-key": key,
          "anthropic-version": "2023-06-01",
          "content-type": "application/json",
        };
        if (fallbacks) headers["anthropic-beta"] = "server-side-fallback-2026-07-01";

        const res = await ctx.http.fetch(API, { method: "POST", headers, body, timeout: 120 });
        const json = res.json as {
          content?: LlmResponse["content"];
          stop_reason?: string;
          usage?: Usage;
          error?: { type?: string; message?: string };
        } | null;
        if (!res.ok) {
          const why = json?.error ? `${json.error.type}: ${json.error.message}` : (res.body ?? "").slice(0, 200);
          throw new AnthropicError(`the Anthropic API answered ${res.status}: ${why}`, res.status);
        }
        const u = json?.usage ?? {};
        return {
          // Thinking blocks are kept as they came: the next turn sends them back.
          content: json?.content ?? [],
          stopReason: json?.stop_reason ?? "end_turn",
          usage: {
            inputTokens: (u.input_tokens ?? 0) + (u.cache_creation_input_tokens ?? 0) + (u.cache_read_input_tokens ?? 0),
            outputTokens: u.output_tokens ?? 0,
          },
        };
      },
    });
  },
});
