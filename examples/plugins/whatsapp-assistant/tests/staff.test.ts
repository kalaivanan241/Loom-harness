import { describe, expect, it } from "@loom/plugin-test";
import { ANN, at, BOB, connected, conversation, deliver, messages, sent, settle, text, webhook } from "./helpers";

const AGENT = "agent@shop.test";

describe("the 24-hour window", () => {
  it("never sends free-form messages after it, and flags the conversation for a template", async (t) => {
    await connected(t, "wamid.tpl");
    await t.mockLlm("Hello!");
    // The customer wrote 30 hours ago (a late delivery).
    await deliver(t, webhook([text("wamid.old", "Are you open?", ANN, at(-30))]));
    await settle(t);
    expect(await conversation(t)).toMatchObject({ mode: "bot", needs_template: true });
    expect(await t.llmRequests()).toEqual([]);
    expect(await sent(t)).toEqual([]);

    const c = (await conversation(t))!;
    const agent = t.as(AGENT, ["WhatsApp Agent"]);
    const refused = await agent.request("POST", `/conversations/${c.id}/reply`, { body: { text: "Yes, 9 to 5" } });
    expect(refused.status).toBe(409);
    expect(refused.body).toMatchObject({ needs_template: true });
    expect(await sent(t)).toEqual([]);

    // A template is allowed.
    const ok = await agent.request("POST", `/conversations/${c.id}/template`, { body: { template: "opening_hours", parameters: ["9am", "5pm"] } });
    expect(ok.status).toBe(200);
    const [template] = await sent(t);
    expect(template).toMatchObject({
      to: ANN,
      type: "template",
      template: { name: "opening_hours", language: { code: "en" }, components: [{ type: "body", parameters: [{ type: "text", text: "9am" }, { type: "text", text: "5pm" }] }] },
    });
    expect((await messages(t)).pop()).toMatchObject({ sender: "staff", sent_by: AGENT, kind: "template", body: 'Template "opening_hours": 9am, 5pm' });
    expect((await agent.request("POST", `/conversations/${c.id}/template`, { body: { template: "Not a name!" } })).status).toBe(400);
  });

  it("opens again when the customer writes", async (t) => {
    await connected(t);
    await t.mockLlm("Hello!");
    await deliver(t, webhook([text("wamid.old", "Hi", ANN, at(-30))]));
    await settle(t);
    await deliver(t, webhook([text("wamid.new", "Hi again")]));
    await settle(t);
    expect((await conversation(t))?.needs_template).toBe(false);
    expect((await sent(t)).length).toBe(1);
  });
});

describe("staff", () => {
  it("take over, reply, hand back and close", async (t) => {
    await connected(t, "wamid.bot", "wamid.staff", "wamid.bot2");
    await t.mockLlm("Hello! How can I help?");
    await deliver(t, webhook([text("wamid.in1", "Hi")]));
    await settle(t);
    const c = (await conversation(t))!;
    const agent = t.as(AGENT, ["WhatsApp Agent"]);

    expect((await agent.request("POST", `/conversations/${c.id}/takeover`)).status).toBe(200);
    expect(await conversation(t)).toMatchObject({ mode: "human", assigned_to: AGENT });

    const replied = await agent.request("POST", `/conversations/${c.id}/reply`, { body: { text: "Hi Ann, it's Sam here." } });
    expect(replied.status).toBe(200);
    expect((await sent(t)).map((m) => (m.text as { body: string }).body)).toEqual(["Hello! How can I help?", "Hi Ann, it's Sam here."]);
    expect((await agent.request("POST", `/conversations/${c.id}/reply`, { body: { text: " " } })).status).toBe(400);

    // While a person has it, the assistant stays out.
    const asked = (await t.llmRequests()).length;
    await deliver(t, webhook([text("wamid.in2", "Thanks Sam")]));
    await settle(t);
    expect((await t.llmRequests()).length).toBe(asked);

    // Handed back: the assistant answers what came in meanwhile.
    expect((await agent.request("POST", `/conversations/${c.id}/handback`)).status).toBe(200);
    await settle(t);
    expect(await conversation(t)).toMatchObject({ mode: "bot", assigned_to: "" });
    expect((await t.llmRequests()).length).toBe(asked + 1);
    const thread = await messages(t);
    expect(thread.filter((m) => m.sender === "system").map((m) => m.body)).toEqual([
      `${AGENT} took over the conversation`,
      `${AGENT} handed the conversation back to the assistant`,
    ]);

    expect((await agent.request("POST", `/conversations/${c.id}/close`)).status).toBe(200);
    expect((await conversation(t))?.mode).toBe("closed");
    // A new message reopens it with the assistant.
    await deliver(t, webhook([text("wamid.in3", "One more thing")]));
    await settle(t);
    expect((await conversation(t))?.mode).toBe("bot");
  });

  it("need the WhatsApp Agent role", async (t) => {
    await connected(t);
    await t.mockLlm("Hello!");
    await deliver(t, webhook([text("wamid.in1", "Hi")]));
    await settle(t);
    const c = (await conversation(t))!;
    const stranger = t.as("clerk@shop.test", ["Sales User"]);
    expect((await stranger.request("POST", `/conversations/${c.id}/takeover`)).status).toBe(403);
    expect((await conversation(t))?.mode).toBe("bot");
    expect((await t.as(AGENT, ["WhatsApp Agent"]).request("POST", "/conversations/nope/takeover")).status).toBe(404);
  });

  it("see the customer's latest conversation on the customer form", async (t) => {
    await connected(t);
    await t.mockLlm("Hello!");
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann Smith", mobile_no: "+44 7700 900123" });
    const bob = await t.insert({ doctype: "Customer", customer_name: "Bob Jones", mobile_no: "+44 7700 900456" });
    await deliver(t, webhook([text("wamid.in1", "Hi")]));
    await settle(t);
    const agent = t.as(AGENT, ["WhatsApp Agent"]);
    const summary = await agent.request("GET", `/customers/${ann.id}/conversation`);
    expect(summary.body).toMatchObject({ mode: "bot", last_message: "Hello!", window_open: true, needs_template: false });
    expect((await agent.request("GET", `/customers/${bob.id}/conversation`)).body).toBeNull();
  });
});

describe("messaging.whatsapp", () => {
  it("sends text inside the window and refuses outside it", async (t) => {
    await connected(t, "wamid.bot", "wamid.svc");
    await t.mockLlm("Hello!");
    await deliver(t, webhook([text("wamid.in1", "Hi")]));
    await settle(t);

    expect(await t.callService("messaging.whatsapp", "windowOpen", "+44 7700 900123")).toBe(true);
    const out = await t.callService("messaging.whatsapp", "sendText", ANN, "Your order has shipped.");
    expect(out).toMatchObject({ id: "wamid.svc", conversation: (await conversation(t))!.id });
    expect((await messages(t)).pop()).toMatchObject({ sender: "system", body: "Your order has shipped.", status: "sent" });

    // A number that never wrote: no window, so no text.
    expect(await t.callService("messaging.whatsapp", "windowOpen", BOB)).toBe(false);
    await expect(t.callService("messaging.whatsapp", "sendText", BOB, "Hi")).rejects.toThrow("only allows a template");
  });

  it("sends templates at any time", async (t) => {
    await connected(t, "wamid.tpl");
    await t.mockLlm("Hello!");
    await deliver(t, webhook([text("wamid.old", "Hi", ANN, at(-48))]));
    await settle(t);
    const out = await t.callService("messaging.whatsapp", "sendTemplate", ANN, "order_shipped", { language: "en_GB", parameters: ["SO-00001"] });
    expect(out).toMatchObject({ id: "wamid.tpl" });
    expect((await sent(t))[0]).toMatchObject({ type: "template", template: { name: "order_shipped", language: { code: "en_GB" } } });
    // A new number needs the business number the site sends from (a setting).
    await expect(t.callService("messaging.whatsapp", "sendTemplate", BOB, "order_shipped")).rejects.toThrow("Business number ID");
  });
});
