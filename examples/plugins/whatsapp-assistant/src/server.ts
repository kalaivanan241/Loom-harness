import { definePlugin, type Context, type Request } from "@loom/plugin-sdk";
import { handOff, registerTools, reply } from "./bot";
import {
  announce,
  customerFor,
  datetime,
  digits,
  findConversation,
  now,
  record,
  toTime,
  WINDOW_MS,
  windowOpen,
  type Conversation,
} from "./conversations";
import { GraphError, signatureValid } from "./graph";
import { OutsideWindow, sendTemplate, sendText } from "./outbound";
import type { WhatsAppService } from "./service";

// What Meta posts to the webhook (only the parts used here).
interface InboundMessage {
  id: string;
  from: string;
  timestamp?: string;
  type: string;
  text?: { body?: string };
  button?: { text?: string };
  interactive?: { button_reply?: { title?: string }; list_reply?: { title?: string } };
}
interface StatusUpdate {
  id: string;
  status: string;
  errors?: { title?: string; message?: string }[];
}
interface WebhookBody {
  entry?: {
    changes?: {
      value?: {
        metadata?: { phone_number_id?: string };
        contacts?: { wa_id?: string; profile?: { name?: string } }[];
        messages?: InboundMessage[];
        statuses?: StatusUpdate[];
      };
    }[];
  }[];
}
interface Inbound {
  message: InboundMessage;
  name: string;
  phoneNumberId: string;
}

/** A message's text, or a short description of what it was. */
function describe(m: InboundMessage): { body: string; kind: "text" | "media" | "other" } {
  const text = m.text?.body ?? m.button?.text ?? m.interactive?.button_reply?.title ?? m.interactive?.list_reply?.title;
  if (text !== undefined) return { body: text, kind: "text" };
  if (["image", "video", "audio", "document", "sticker"].includes(m.type)) return { body: `[${m.type}]`, kind: "media" };
  return { body: `[${m.type}]`, kind: "other" };
}

/** Status changes only move forward ("read" never goes back to "delivered"). */
const STATUS_ORDER = ["sent", "delivered", "read"];

function errorResponse(e: unknown) {
  if (e instanceof OutsideWindow) return { status: 409, body: { error: e.message, needs_template: true } };
  if (e instanceof GraphError) return { status: 502, body: { error: e.message } };
  throw e;
}

export default definePlugin({
  setup(ctx: Context) {
    registerTools(ctx);

    // GET: Meta checks the webhook once, with the verify token set on both sides.
    ctx.api.get(
      "/webhooks/whatsapp",
      async (req) => {
        const token = await ctx.secrets.get("whatsapp_verify_token");
        const given = req.query["hub.verify_token"] ?? "";
        if (req.query["hub.mode"] !== "subscribe" || !token || !ctx.crypto.timingSafeEqual(token, given)) {
          return { status: 403, body: "verification failed" };
        }
        return { status: 200, body: req.query["hub.challenge"] ?? "" };
      },
      { auth: "public" },
    );

    // POST: messages and delivery statuses. Check the signature over the raw
    // body, queue the work and answer at once; Meta retries slow webhooks.
    ctx.api.post(
      "/webhooks/whatsapp",
      async (req) => {
        const secret = await ctx.secrets.get("whatsapp_app_secret");
        if (!signatureValid(ctx, secret, req.body, req.headers["x-hub-signature-256"])) {
          return { status: 401, body: "bad signature" };
        }
        const body = req.json as WebhookBody | null;
        if (!body || typeof body !== "object") return { status: 400, body: "expected JSON" };
        for (const change of (body.entry ?? []).flatMap((e) => e.changes ?? [])) {
          const value = change.value ?? {};
          const phoneNumberId = value.metadata?.phone_number_id ?? "";
          for (const message of value.messages ?? []) {
            if (!message?.id || !message.from) continue;
            const contact = (value.contacts ?? []).find((c) => c.wa_id === message.from);
            const job: Inbound = { message, name: contact?.profile?.name ?? "", phoneNumberId };
            await ctx.queue.enqueue("inbound", job, { dedupeKey: `in:${message.id}` });
          }
          for (const status of value.statuses ?? []) {
            if (status?.id) await ctx.queue.enqueue("status", status, { dedupeKey: `status:${status.id}:${status.status}` });
          }
        }
        return { status: 200, body: "ok" };
      },
      { auth: "public" },
    );

    ctx.queue.handle<Inbound>("inbound", async ({ message, name, phoneNumberId }) => {
      // Meta delivers a webhook again if it isn't sure we got it.
      if (await ctx.docs.exists("WA Message", { wa_message_id: message.id })) return;
      const phone = digits(message.from);
      const sentAt = Number(message.timestamp) * 1000 || now(ctx);
      let conversation: Conversation =
        (await findConversation(ctx, phone)) ??
        (await ctx.docs.insert({
          doctype: "WA Conversation",
          phone,
          contact_name: name || phone,
          customer: (await customerFor(ctx, phone)) ?? undefined,
          mode: "bot",
          phone_number_id: phoneNumberId,
        }));

      const changes: Partial<Conversation> = {};
      if (phoneNumberId && phoneNumberId !== conversation.phone_number_id) changes.phone_number_id = phoneNumberId;
      if (sentAt >= (toTime(conversation.last_inbound_at) ?? 0)) {
        changes.last_inbound_at = datetime(sentAt);
        changes.window_expires_at = datetime(sentAt + WINDOW_MS);
        if (sentAt + WINDOW_MS > now(ctx)) changes.needs_template = false;
      }
      if (!conversation.customer) {
        const customer = await customerFor(ctx, phone);
        if (customer) changes.customer = customer;
      }
      if (name && conversation.contact_name === conversation.phone) changes.contact_name = name;
      // A new message reopens a closed conversation, with the assistant.
      if (conversation.mode === "closed") changes.mode = "bot";
      if (Object.keys(changes).length > 0) conversation = await ctx.docs.update("WA Conversation", conversation.id, changes);

      const { body, kind } = describe(message);
      await record(ctx, {
        conversation: conversation.id,
        direction: "in",
        sender: "customer",
        body,
        kind,
        status: "received",
        wa_message_id: message.id,
        sent_at: datetime(sentAt),
      });
      if (conversation.mode !== "bot") return;
      if (kind === "text") {
        await ctx.queue.enqueue("reply", { conversation: conversation.id }, { dedupeKey: `reply:${conversation.id}` });
      } else {
        await handOff(ctx, conversation, `the customer sent ${body}`);
      }
    });

    ctx.queue.handle<{ conversation: string }>("reply", async ({ conversation }) => {
      await reply(ctx, conversation);
    });

    ctx.queue.handle<StatusUpdate>("status", async (status) => {
      const [message] = await ctx.docs.list("WA Message", { filters: { wa_message_id: status.id }, limit: 1 });
      if (!message) return;
      if (status.status === "failed") {
        const error = (status.errors ?? []).map((e) => e.message ?? e.title).filter(Boolean).join("; ") || "WhatsApp couldn't deliver it";
        await ctx.docs.update("WA Message", message.id, { status: "failed", error });
      } else if (STATUS_ORDER.indexOf(status.status) > STATUS_ORDER.indexOf(message.status ?? "")) {
        await ctx.docs.update("WA Message", message.id, { status: status.status as "sent" | "delivered" | "read" });
      } else {
        return;
      }
      await announce(ctx, message.conversation);
    });

    // Staff actions, as the person using the inbox (they need the
    // WhatsApp Agent role or System Manager).
    const action = (name: string, run: (c: Conversation, req: Request) => Promise<unknown>) =>
      ctx.api.post(`/conversations/:id/${name}`, async (req) => {
        const conversation = await ctx.docs.get("WA Conversation", req.params.id ?? "");
        if (!conversation) return { status: 404, body: "no such conversation" };
        try {
          return await run(conversation, req);
        } catch (e) {
          return errorResponse(e);
        }
      });

    action("takeover", async (c, req) => {
      const updated = await ctx.docs.update("WA Conversation", c.id, { mode: "human", assigned_to: req.user ?? "" });
      await record(ctx, { conversation: c.id, direction: "out", sender: "system", body: `${req.user} took over the conversation`, status: "sent" });
      return updated;
    });

    action("handback", async (c, req) => {
      const updated = await ctx.docs.update("WA Conversation", c.id, { mode: "bot", assigned_to: "", handoff_reason: "" });
      await record(ctx, { conversation: c.id, direction: "out", sender: "system", body: `${req.user} handed the conversation back to the assistant`, status: "sent" });
      // Anything the customer wrote meanwhile gets an answer.
      await ctx.queue.enqueue("reply", { conversation: c.id }, { dedupeKey: `reply:${c.id}` });
      return updated;
    });

    action("close", async (c) => {
      const updated = await ctx.docs.update("WA Conversation", c.id, { mode: "closed", assigned_to: "" });
      await announce(ctx, c.id);
      return updated;
    });

    action("reply", async (c, req) => {
      const text = String((req.json as { text?: unknown } | null)?.text ?? "").trim();
      if (!text) return { status: 400, body: "write a message" };
      // A person writing takes the conversation over.
      if (c.mode !== "human" || c.assigned_to !== req.user) {
        c = await ctx.docs.update("WA Conversation", c.id, { mode: "human", assigned_to: req.user ?? "" });
      }
      return await sendText(ctx, c, text, { sender: "staff", user: req.user ?? undefined });
    });

    action("template", async (c, req) => {
      const input = (req.json ?? {}) as { template?: unknown; language?: unknown; parameters?: unknown };
      const template = String(input.template ?? "").trim();
      if (!/^[a-z0-9_]+$/.test(template)) return { status: 400, body: "name an approved template, e.g. order_update" };
      const parameters = Array.isArray(input.parameters) ? input.parameters.map(String) : [];
      return await sendTemplate(ctx, c, template, { language: String(input.language ?? "") || undefined, parameters }, {
        sender: "staff",
        user: req.user ?? undefined,
      });
    });

    // For the customer form's sidebar: the customer's latest conversation.
    ctx.api.get("/customers/:id/conversation", async (req) => {
      const [c] = await ctx.docs.list("WA Conversation", {
        filters: { customer: req.params.id ?? "" },
        orderBy: "last_message_at desc",
        limit: 1,
      });
      if (!c) return null;
      return {
        id: c.id,
        mode: c.mode,
        last_message: c.last_message,
        last_message_at: c.last_message_at,
        window_open: windowOpen(ctx, c),
        needs_template: Boolean(c.needs_template),
      };
    });

    // messaging.whatsapp@1, for other plugins and workflows.
    const service: WhatsAppService = {
      async sendText(to, text) {
        const c = await findConversation(ctx, to);
        if (!c) throw new OutsideWindow();
        const sent = await sendText(ctx, c, String(text), { sender: "system", user: ctx.caller?.plugin });
        return { id: sent.wa_message_id ?? "", conversation: c.id };
      },
      async sendTemplate(to, template, options) {
        const phone = digits(to);
        if (phone.length < 6) throw new Error(`${to} isn't a phone number`);
        const c =
          (await findConversation(ctx, phone)) ??
          (await ctx.docs.insert({
            doctype: "WA Conversation",
            phone,
            contact_name: phone,
            customer: (await customerFor(ctx, phone)) ?? undefined,
            mode: "bot",
          }));
        const sent = await sendTemplate(ctx, c, String(template), options ?? {}, { sender: "system", user: ctx.caller?.plugin });
        return { id: sent.wa_message_id ?? "", conversation: c.id };
      },
      async windowOpen(to) {
        const c = await findConversation(ctx, to);
        return c ? windowOpen(ctx, c) : false;
      },
    };
    ctx.provide("messaging.whatsapp", { ...service });

    ctx.ui.page({ route: "inbox", title: "WhatsApp", entry: "inbox.html" });
    ctx.ui.slot("form.sidebar", { entry: "customer-sidebar.js", title: "WhatsApp" });
  },
});
