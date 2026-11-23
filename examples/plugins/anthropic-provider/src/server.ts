// llm.provider.anthropic: ctx.llm.run's requests, sent to Anthropic's
// Messages API. Loom's message and block format is the Messages API's, so
// this mostly renames fields. The API key is a secret ("anthropic_api_key");
// its value is scrubbed from this plugin's logs and errors.
import { definePlugin, type LlmBlock, type LlmRequest, type LlmResponse } from "@loom/plugin-sdk";

const DEFAULT_MODEL = "claude-opus-5-5";

interface ApiResponse {
  content?: LlmBlock[];
  stop_reason?: string;
  usage?: { input_tokens?: number; output_tokens?: number };
  error?: { type?: string; message?: string };
}

export default definePlugin({
  setup(ctx) {
    ctx.provide("llm.provider.anthropic", {
      async complete(request: LlmRequest): Promise<LlmResponse> {
        const key = await ctx.secrets.get("anthropic_api_key");
        if (!key) throw new Error("set the anthropic-provider plugin's anthropic_api_key secret");
        const settings = ctx.settings.get();
        const body: Record<string, unknown> = {
          model: request.model || settings.model || DEFAULT_MODEL,
          max_tokens: request.maxTokens,
          messages: request.messages,
        };
        if (request.system) body.system = request.system;
        if (request.tools.length > 0) body.tools = request.tools;
        const res = await ctx.http.fetch("https://api.anthropic.com/v1/messages", {
          method: "POST",
          headers: { "x-api-key": key, "anthropic-version": "2023-06-01", "content-type": "application/json" },
          body,
          timeout: Math.min(Math.max(settings.timeout ?? 120, 10), 120),
        });
        const json = (res.json ?? {}) as ApiResponse;
        if (!res.ok) {
          const error = new Error(json.error?.message ?? `Anthropic answered ${res.status}`);
          error.name = res.status === 429 || res.status === 529 ? "Busy" : "ProviderError";
          throw error;
        }
        return {
          content: json.content ?? [],
          stopReason: json.stop_reason ?? "end_turn",
          usage: { inputTokens: json.usage?.input_tokens ?? 0, outputTokens: json.usage?.output_tokens ?? 0 },
        };
      },
    });
  },
});
