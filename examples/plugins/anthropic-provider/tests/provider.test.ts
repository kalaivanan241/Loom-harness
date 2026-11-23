import { describe, expect, it } from "@loom/plugin-test";

const REQUEST = {
  model: null,
  system: "Be brief.",
  messages: [{ role: "user", content: "What's the status of SO-1?" }],
  tools: [{ name: "order", description: "An order", input_schema: { type: "object", properties: { id: { type: "string" } } } }],
  maxTokens: 1000,
};

describe("llm.provider.anthropic", () => {
  it("sends Loom's request as a Messages API call and maps the answer back", async (t) => {
    await t.secrets({ anthropic_api_key: "sk-test" });
    await t.mockHttp("api.anthropic.com", {
      status: 200,
      body: {
        content: [{ type: "tool_use", id: "toolu_1", name: "order", input: { id: "SO-1" } }],
        stop_reason: "tool_use",
        usage: { input_tokens: 120, output_tokens: 30 },
      },
    });
    const out = await t.callService("llm.provider.anthropic", "complete", REQUEST);
    expect(out).toEqual({
      content: [{ type: "tool_use", id: "toolu_1", name: "order", input: { id: "SO-1" } }],
      stopReason: "tool_use",
      usage: { inputTokens: 120, outputTokens: 30 },
    });
    const [sent] = await t.httpRequests();
    expect(sent).toMatchObject({ method: "POST", url: "https://api.anthropic.com/v1/messages" });
    expect(sent!.headers).toMatchObject({ "x-api-key": "sk-test", "anthropic-version": "2023-06-01" });
    expect(JSON.parse(sent!.body)).toEqual({
      model: "claude-opus-5-5",
      max_tokens: 1000,
      system: "Be brief.",
      messages: REQUEST.messages,
      tools: REQUEST.tools,
    });
  });

  it("uses the model the caller names", async (t) => {
    await t.secrets({ anthropic_api_key: "sk-test" });
    await t.mockHttp("api.anthropic.com", { status: 200, body: { content: [{ type: "text", text: "Hi" }], stop_reason: "end_turn" } });
    await t.callService("llm.provider.anthropic", "complete", { ...REQUEST, model: "claude-sonnet-5-5", tools: [] });
    const body = JSON.parse((await t.httpRequests())[0]!.body);
    expect(body.model).toBe("claude-sonnet-5-5");
    expect(body.tools).toBe(undefined);
  });

  it("reports the API's errors, and a missing key", async (t) => {
    await expect(t.callService("llm.provider.anthropic", "complete", REQUEST)).rejects.toThrow("anthropic_api_key");
    await t.secrets({ anthropic_api_key: "sk-test" });
    await t.mockHttp("api.anthropic.com", { status: 400, body: { type: "error", error: { type: "invalid_request_error", message: "max_tokens: too large" } } });
    await expect(t.callService("llm.provider.anthropic", "complete", REQUEST)).rejects.toThrow("max_tokens: too large");
  });
});
