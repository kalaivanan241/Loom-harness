import { describe, expect, it } from "@loom/plugin-test";

const KEY = "llm.provider.anthropic";
const TOOL_USE = {
  id: "msg_1",
  type: "message",
  role: "assistant",
  content: [
    { type: "thinking", thinking: "", signature: "sig" },
    { type: "tool_use", id: "toolu_1", name: "orders", input: { customer: "Acme" } },
  ],
  stop_reason: "tool_use",
  usage: { input_tokens: 100, cache_read_input_tokens: 20, output_tokens: 30 },
};

const request = {
  model: null,
  system: "Help the customer.",
  messages: [{ role: "user", content: "my orders?" }],
  tools: [{ name: "orders", description: "The customer's orders", input_schema: { type: "object" } }],
  maxTokens: 16000,
};

describe("llm.provider.anthropic", () => {
  it("calls the Messages API and maps the answer", async (t) => {
    await t.secrets({ api_key: "sk-test" });
    await t.mockHttp("api.anthropic.com", { status: 200, body: TOOL_USE });
    const res = await t.callService(KEY, "complete", request);
    expect(res).toEqual({
      content: TOOL_USE.content,
      stopReason: "tool_use",
      usage: { inputTokens: 120, outputTokens: 30 },
    });

    const [sent] = await t.httpRequests();
    expect(sent.method).toBe("POST");
    expect(sent.url).toBe("https://api.anthropic.com/v1/messages");
    expect(sent.headers).toMatchObject({
      "x-api-key": "sk-test",
      "anthropic-version": "2023-06-01",
      "anthropic-beta": "server-side-fallback-2026-07-01",
    });
    expect(JSON.parse(sent.body)).toMatchObject({
      model: "claude-opus-5-5",
      max_tokens: 16000,
      system: "Help the customer.",
      messages: request.messages,
      tools: [{ name: "orders", description: "The customer's orders", input_schema: { type: "object" } }],
      output_config: { effort: "medium" },
      fallbacks: "default",
    });
  });

  it("leaves out fallbacks for a model without them, and tools when there are none", async (t) => {
    await t.secrets({ api_key: "sk-test" });
    await t.mockHttp("api.anthropic.com", {
      status: 200,
      body: { content: [{ type: "text", text: "hi" }], stop_reason: "end_turn", usage: { input_tokens: 5, output_tokens: 1 } },
    });
    const res = await t.callService(KEY, "complete", { ...request, model: "claude-haiku-5-5", tools: [], system: null });
    expect(res).toMatchObject({ content: [{ type: "text", text: "hi" }], stopReason: "end_turn" });
    const [sent] = await t.httpRequests();
    const body = JSON.parse(sent.body);
    expect(body.model).toBe("claude-haiku-5-5");
    expect(body.fallbacks).toBe(undefined);
    expect(body.tools).toBe(undefined);
    expect(body.system).toBe(undefined);
    expect("anthropic-beta" in sent.headers).toBe(false);
  });

  it("reports the API's error", async (t) => {
    await t.secrets({ api_key: "sk-test" });
    await t.mockHttp("api.anthropic.com", {
      status: 429,
      body: { type: "error", error: { type: "rate_limit_error", message: "slow down" } },
    });
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("429: rate_limit_error: slow down");
  });

  it("needs the API key", async (t) => {
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("loom plugin secret anthropic api_key");
    expect(await t.httpRequests()).toEqual([]);
  });
});
