import { describe, expect, it } from "@loom/plugin-test";
import { ANN, APP_SECRET, at, BUSINESS, connected, conversation, deliver, messages, sent, settle, text, VERIFY_TOKEN, webhook } from "./helpers";

describe("the webhook", () => {
  it("answers Meta's verification with the challenge, only with the right token", async (t) => {
    await connected(t);
    const ok = await t.request("GET", `/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token=${VERIFY_TOKEN}&hub.challenge=4242`);
    expect(ok).toMatchObject({ status: 200, body: "4242" });
    const wrong = await t.request("GET", "/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token=guess&hub.challenge=4242");
    expect(wrong.status).toBe(403);
  });

  it("rejects a bad signature, and a body changed after signing", async (t) => {
    await connected(t);
    const body = webhook([text("wamid.in1", "Hi")]);
    expect((await deliver(t, body, "sha256=00")).status).toBe(401);
    expect((await deliver(t, body, "")).status).toBe(401);
    // Signed, then altered: the signature covers the exact bytes.
    const signature = `sha256=${await t.hmacSha256(APP_SECRET, body)}`;
    expect((await deliver(t, body.replace("Hi", "Hi!"), signature)).status).toBe(401);
    expect(await t.advance("1m")).toBe(0);
    expect(await conversation(t)).toBeNull();
  });

  it("answers at once and stores the message in a job", async (t) => {
    await connected(t, "wamid.out1");
    await t.mockLlm("Hello! How can I help?");
    const res = await deliver(t, webhook([text("wamid.in1", "Hi there")]));
    expect(res.status).toBe(200);
    // Nothing is stored until the job runs.
    expect(await conversation(t)).toBeNull();
    await settle(t);
    const c = await conversation(t);
    expect(c).toMatchObject({ phone: ANN, contact_name: "Ann", mode: "bot", phone_number_id: BUSINESS, needs_template: false });
    expect(Boolean(c?.window_expires_at)).toBe(true);
    const thread = await messages(t);
    expect(thread.map((m) => [m.direction, m.sender, m.body, m.status])).toEqual([
      ["in", "customer", "Hi there", "received"],
      ["out", "bot", "Hello! How can I help?", "sent"],
    ]);
    expect(thread[1]!.wa_message_id).toBe("wamid.out1");
    const [message] = await sent(t);
    expect(message).toMatchObject({
      url: `https://graph.facebook.com/v21.0/${BUSINESS}/messages`,
      auth: "Bearer test-token",
      messaging_product: "whatsapp",
      to: ANN,
      type: "text",
      text: { body: "Hello! How can I help?" },
    });
  });

  it("ignores a duplicate delivery, before and after it was processed", async (t) => {
    await connected(t);
    await t.mockLlm("Hello!");
    const body = webhook([text("wamid.dup", "Hi")]);
    await deliver(t, body);
    await deliver(t, body);
    await settle(t);
    await deliver(t, body);
    await settle(t);
    const thread = await messages(t);
    expect(thread.filter((m) => m.direction === "in").length).toBe(1);
    expect(thread.filter((m) => m.sender === "bot").length).toBe(1);
    expect((await sent(t)).length).toBe(1);
  });

  it("links the conversation to the customer with that mobile number", async (t) => {
    await connected(t);
    await t.mockLlm("Hello!");
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann Smith", mobile_no: "+44 7700 900123" });
    await t.insert({ doctype: "Customer", customer_name: "Someone else", mobile_no: "+1 555 0100" });
    await deliver(t, webhook([text("wamid.in1", "Hi")]));
    await settle(t);
    expect((await conversation(t))?.customer).toBe(ann.id);
  });

  it("hands photos and other media to a person instead of the assistant", async (t) => {
    await connected(t);
    await deliver(t, webhook([{ id: "wamid.img", from: ANN, timestamp: at(), type: "image", image: { id: "media-1" } }]));
    await settle(t);
    expect(await conversation(t)).toMatchObject({ mode: "human", handoff_reason: "the customer sent [image]" });
    expect(await t.llmRequests()).toEqual([]);
  });

  it("records delivery statuses, never going backwards", async (t) => {
    await connected(t, "wamid.out1");
    await t.mockLlm("Hello!");
    await deliver(t, webhook([text("wamid.in1", "Hi")]));
    await settle(t);
    const status = (s: string, extra: object = {}) => ({ id: "wamid.out1", status: s, timestamp: at(), recipient_id: ANN, ...extra });
    await deliver(t, webhook([], [status("read")]));
    await deliver(t, webhook([], [status("delivered")]));
    await settle(t);
    const reply = (await messages(t)).find((m) => m.wa_message_id === "wamid.out1");
    expect(reply?.status).toBe("read");
    await deliver(t, webhook([], [status("failed", { errors: [{ code: 131047, title: "Re-engagement message", message: "More than 24 hours have passed" }] })]));
    await settle(t);
    const failed = (await messages(t)).find((m) => m.wa_message_id === "wamid.out1");
    expect(failed).toMatchObject({ status: "failed", error: "More than 24 hours have passed" });
  });
});
