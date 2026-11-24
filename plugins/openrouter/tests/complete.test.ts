import { describe, expect, it } from "@loom/plugin-test";

const KEY = "llm.provider.openrouter";
const MODEL = "anthropic/claude-opus-5.5";

const request = {
  model: MODEL,
  system: "Help the customer.",
  messages: [{ role: "user", content: "my orders?" }],
  tools: [{ name: "orders", description: "The customer's orders", input_schema: { type: "object" } }],
  maxTokens: 16000,
};

const TOOL_CALL = {
  id: "gen-1",
  choices: [
    {
      finish_reason: "tool_calls",
      message: {
        role: "assistant",
        content: "Let me look.",
        tool_calls: [{ id: "call_1", type: "function", function: { name: "orders", arguments: '{"customer":"Acme"}' } }],
        reasoning_details: [{ type: "reasoning.encrypted", data: "opaque" }],
      },
    },
  ],
  usage: { prompt_tokens: 120, completion_tokens: 30 },
};

function answer(content: string, finish = "stop") {
  return { choices: [{ finish_reason: finish, message: { role: "assistant", content } }], usage: { prompt_tokens: 5, completion_tokens: 1 } };
}

describe("llm.provider.openrouter", () => {
  it("calls chat completions and maps tool calls to tool_use", async (t) => {
    await t.secrets({ api_key: "sk-or-test" });
    await t.mockHttp("openrouter.ai", { status: 200, body: TOOL_CALL });
    const res = await t.callService(KEY, "complete", request);
    expect(res).toEqual({
      content: [
        { type: "reasoning", details: [{ type: "reasoning.encrypted", data: "opaque" }] },
        { type: "text", text: "Let me look." },
        { type: "tool_use", id: "call_1", name: "orders", input: { customer: "Acme" } },
      ],
      stopReason: "tool_use",
      usage: { inputTokens: 120, outputTokens: 30 },
    });

    const [sent] = await t.httpRequests();
    expect(sent.method).toBe("POST");
    expect(sent.url).toBe("https://openrouter.ai/api/v1/chat/completions");
    expect(sent.headers).toMatchObject({ authorization: "Bearer sk-or-test" });
    expect(JSON.parse(sent.body)).toEqual({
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

  it("sends tool uses, results and reasoning back in chat form", async (t) => {
    await t.secrets({ api_key: "sk-or-test" });
    await t.mockHttp("openrouter.ai", { status: 200, body: answer("You have 2 orders.") });
    const res = await t.callService(KEY, "complete", {
      ...request,
      messages: [
        { role: "user", content: [{ type: "text", text: "my orders?" }] },
        {
          role: "assistant",
          content: [
            { type: "reasoning", details: [{ type: "reasoning.encrypted", data: "opaque" }] },
            { type: "text", text: "Let me look." },
            { type: "tool_use", id: "call_1", name: "orders", input: { customer: "Acme" } },
            { type: "tool_use", id: "call_2", name: "orders", input: {} },
          ],
        },
        {
          role: "user",
          content: [
            { type: "tool_result", tool_use_id: "call_1", content: '["SO-1","SO-2"]' },
            { type: "tool_result", tool_use_id: "call_2", content: "customer is required", is_error: true },
          ],
        },
      ],
    });
    expect(res).toEqual({
      content: [{ type: "text", text: "You have 2 orders." }],
      stopReason: "end_turn",
      usage: { inputTokens: 5, outputTokens: 1 },
    });

    const [sent] = await t.httpRequests();
    expect(JSON.parse(sent.body).messages).toEqual([
      { role: "system", content: "Help the customer." },
      { role: "user", content: "my orders?" },
      {
        role: "assistant",
        content: "Let me look.",
        tool_calls: [
          { id: "call_1", type: "function", function: { name: "orders", arguments: '{"customer":"Acme"}' } },
          { id: "call_2", type: "function", function: { name: "orders", arguments: "{}" } },
        ],
        reasoning_details: [{ type: "reasoning.encrypted", data: "opaque" }],
      },
      { role: "tool", tool_call_id: "call_1", content: '["SO-1","SO-2"]' },
      { role: "tool", tool_call_id: "call_2", content: "Error: customer is required" },
    ]);
  });

  it("maps finish reasons, and leaves out tools and the system prompt when there are none", async (t) => {
    await t.secrets({ api_key: "sk-or-test" });
    await t.mockHttp("openrouter.ai", [
      { status: 200, body: answer("cut", "length") },
      { status: 200, body: answer("", "content_filter") },
    ]);
    const bare = { ...request, tools: [], system: null };
    expect(await t.callService(KEY, "complete", bare)).toMatchObject({
      content: [{ type: "text", text: "cut" }],
      stopReason: "max_tokens",
    });
    expect(await t.callService(KEY, "complete", bare)).toMatchObject({ content: [], stopReason: "refusal" });
    const [sent] = await t.httpRequests();
    const body = JSON.parse(sent.body);
    expect(body.tools).toBe(undefined);
    expect(body.messages).toEqual([{ role: "user", content: "my orders?" }]);
  });

  it("passes arguments that aren't JSON to the tool as they came", async (t) => {
    await t.secrets({ api_key: "sk-or-test" });
    await t.mockHttp("openrouter.ai", {
      status: 200,
      body: {
        choices: [
          {
            finish_reason: "stop",
            message: { content: null, tool_calls: [{ type: "function", function: { name: "orders", arguments: "{customer:" } }] },
          },
        ],
      },
    });
    expect(await t.callService(KEY, "complete", request)).toEqual({
      content: [{ type: "tool_use", id: "call_0", name: "orders", input: "{customer:" }],
      stopReason: "tool_use",
      usage: { inputTokens: 0, outputTokens: 0 },
    });
  });

  it("reports OpenRouter's errors", async (t) => {
    await t.secrets({ api_key: "sk-or-test" });
    await t.mockHttp("openrouter.ai", [
      { status: 402, body: { error: { code: 402, message: "Insufficient credits" } } },
      { status: 200, body: { choices: [{ finish_reason: "error", error: { message: "upstream timed out" }, message: { content: "" } }] } },
      { status: 200, body: { id: "gen-2" } },
    ]);
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("OpenRouter answered 402: Insufficient credits");
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("OpenRouter failed: upstream timed out");
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("OpenRouter sent no answer");
  });

  it("needs the API key and a model", async (t) => {
    await expect(t.callService(KEY, "complete", request)).rejects.toThrow("loom plugin secret openrouter api_key");
    await t.secrets({ api_key: "sk-or-test" });
    await expect(t.callService(KEY, "complete", { ...request, model: null })).rejects.toThrow(
      "choose a model in OpenRouter Settings",
    );
    expect(await t.httpRequests()).toEqual([]);
  });
});
