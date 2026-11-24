import { describe, expect, it } from "@loom/plugin-test";

// The conversion is plugins/openrouter's (the same src/chat.ts), tested there.
const KEY = "llm.provider.deepinfra";
const MODEL = "Qwen/Qwen3-Coder-480B-A35B-Instruct";

const request = {
  model: MODEL,
  system: "Help the customer.",
  messages: [{ role: "user", content: "my orders?" }],
  tools: [{ name: "orders", description: "The customer's orders", input_schema: { type: "object" } }],
  maxTokens: 16000,
};

describe("llm.provider.deepinfra", () => {
  it("calls DeepInfra's OpenAI-compatible API and maps the answer", async (t) => {
    await t.secrets({ api_key: "di-test" });
    await t.mockHttp("api.deepinfra.com", {
      status: 200,
      body: {
        choices: [
          {
            finish_reason: "tool_calls",
            message: {
              content: null,
              tool_calls: [{ id: "call_1", type: "function", function: { name: "orders", arguments: '{"customer":"Acme"}' } }],
            },
          },
        ],
        usage: { prompt_tokens: 80, completion_tokens: 12 },
      },
    });
    expect(await t.callService(KEY, "complete", request)).toEqual({
      content: [{ type: "tool_use", id: "call_1", name: "orders", input: { customer: "Acme" } }],
      stopReason: "tool_use",
      usage: { inputTokens: 80, outputTokens: 12 },
    });

    const [sent] = await t.httpRequests();
    expect(sent.url).toBe("https://api.deepinfra.com/v1/openai/chat/completions");
    expect(sent.headers).toMatchObject({ authorization: "Bearer di-test" });
    expect(JSON.parse(sent.body)).toMatchObject({
      model: MODEL,
      max_tokens: 16000,
      messages: [
        { role: "system", content: "Help the customer." },
        { role: "user", content: "my orders?" },
      ],
      tools: [
        { type: "function", function: { name: "orders", description: "The customer's orders", parameters: { type: "object" } } },
      ],
    });
  });

  it("reports DeepInfra's errors", async (t) => {
    await t.secrets({ api_key: "di-test" });
    await t.mockHttp("api.deepinfra.com", [
      { status: 401, body: { detail: { error: "Invalid token" } } },
      { status: 400, body: { error: { message: "Model does not support tools" } } },
    ]);
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow('DeepInfra answered 401: {"error":"Invalid token"}');
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("DeepInfra answered 400: Model does not support tools");
  });

  it("needs the API key and a model", async (t) => {
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("loom plugin secret deepinfra api_key");
    await t.secrets({ api_key: "di-test" });
    await expect(t.callService(KEY, "complete", { ...request, model: null })).rejects.toThrow(
      "choose a model in DeepInfra Settings",
    );
    expect(await t.httpRequests()).toEqual([]);
  });
});
