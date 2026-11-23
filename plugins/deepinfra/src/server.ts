import { definePlugin, type LlmRequest, type LlmResponse } from "@loom/plugin-sdk";
import { chatBody, fromChat, ProviderError } from "./chat";

const API = "https://api.deepinfra.com/v1/openai/chat/completions";

interface Settings {
  model?: string;
}

export default definePlugin({
  setup(ctx) {
    const settings = ctx.settings as Settings;

    ctx.provide("llm.provider.deepinfra", {
      async complete(req: LlmRequest): Promise<LlmResponse> {
        const key = await ctx.secrets.get("api_key");
        if (!key) throw new ProviderError("set the API key: loom plugin secret deepinfra api_key", 0);
        const model = req.model ?? settings.model;
        if (!model) throw new ProviderError("choose a model in DeepInfra Settings, such as Qwen/Qwen3-Coder-480B-A35B-Instruct", 0);

        const res = await ctx.http.fetch(API, {
          method: "POST",
          headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
          body: chatBody(req, model),
          timeout: 120,
        });
        return fromChat("DeepInfra", res);
      },
    });
  },
});
