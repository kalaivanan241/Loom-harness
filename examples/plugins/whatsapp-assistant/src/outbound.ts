// Sending: free-form text only inside the 24-hour window, templates at any
// time. Every message sent is recorded, failures included.
import type { Context, Doc } from "@loom/plugin-sdk";
import { needsTemplate, record, windowOpen, type Conversation } from "./conversations";
import { GraphError, sendMessage, templatePayload, textPayload } from "./graph";

export class OutsideWindow extends Error {
  constructor() {
    super("More than 24 hours since the customer's last message: WhatsApp only allows a template message now.");
    this.name = "OutsideWindow";
  }
}

interface From {
  sender: "bot" | "staff" | "system";
  /** The staff member, for sender "staff". */
  user?: string;
}

/** The business number to send from: the one the customer wrote to, or the configured one. */
function businessNumber(ctx: Context, conversation: Conversation): string {
  const id = conversation.phone_number_id || ctx.settings.get().phone_number_id;
  if (!id) throw new GraphError("set the plugin's Business number ID", 0);
  return id;
}

async function send(
  ctx: Context,
  conversation: Conversation,
  payload: Record<string, unknown>,
  message: { body: string; kind: "text" | "template"; from: From },
): Promise<Doc<"WA Message">> {
  const base = {
    conversation: conversation.id,
    direction: "out" as const,
    sender: message.from.sender,
    sent_by: message.from.user,
    body: message.body,
    kind: message.kind,
  };
  try {
    const id = await sendMessage(ctx, businessNumber(ctx, conversation), payload);
    return await record(ctx, { ...base, status: "sent", wa_message_id: id });
  } catch (e) {
    const error = e instanceof Error ? e.message : String(e);
    await record(ctx, { ...base, status: "failed", error });
    throw e;
  }
}

export async function sendText(ctx: Context, conversation: Conversation, text: string, from: From): Promise<Doc<"WA Message">> {
  if (!windowOpen(ctx, conversation)) {
    await needsTemplate(ctx, conversation);
    throw new OutsideWindow();
  }
  return await send(ctx, conversation, textPayload(conversation.phone, text), { body: text, kind: "text", from });
}

export async function sendTemplate(
  ctx: Context,
  conversation: Conversation,
  template: string,
  options: { language?: string; parameters?: string[] },
  from: From,
): Promise<Doc<"WA Message">> {
  const parameters = (options.parameters ?? []).map(String);
  const payload = templatePayload(conversation.phone, template, options.language || "en", parameters);
  const body = `Template "${template}"${parameters.length ? `: ${parameters.join(", ")}` : ""}`;
  return await send(ctx, conversation, payload, { body, kind: "template", from });
}
