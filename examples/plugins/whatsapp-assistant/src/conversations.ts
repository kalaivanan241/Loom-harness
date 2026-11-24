// Conversations: who a number belongs to, the 24-hour service window, and
// recording messages.
import type { Context, Doc } from "@loom/plugin-sdk";

export type Conversation = Doc<"WA Conversation">;

/** WhatsApp lets a business send free-form messages for 24 hours after the customer's last one. */
export const WINDOW_MS = 24 * 60 * 60 * 1000;

/** A phone number's digits: "+44 7700 900123" → "447700900123". */
export function digits(phone: string | null | undefined): string {
  return String(phone ?? "").replace(/\D/g, "");
}

/** The same number, written with or without the country code or a leading 0. */
export function sameNumber(a: string, b: string): boolean {
  const x = digits(a);
  const y = digits(b);
  if (!x || !y) return false;
  if (x === y) return true;
  return x.length >= 9 && y.length >= 9 && x.slice(-9) === y.slice(-9);
}

/** A Datetime field's value as milliseconds (stored in UTC). */
export function toTime(value: string | null | undefined): number | null {
  if (!value) return null;
  const s = value.includes("T") ? value : value.replace(" ", "T");
  const t = Date.parse(/[zZ]|[+-]\d\d:?\d\d$/.test(s) ? s : `${s}Z`);
  return Number.isNaN(t) ? null : t;
}

/** Milliseconds as a Datetime field's value. */
export function datetime(ms: number): string {
  return new Date(ms).toISOString().slice(0, 19).replace("T", " ");
}

export function now(ctx: Context): number {
  return Date.parse(ctx.date.now());
}

/** Whether a free-form message can be sent in this conversation now. */
export function windowOpen(ctx: Context, conversation: Conversation): boolean {
  const ends = toTime(conversation.window_expires_at);
  return ends !== null && now(ctx) < ends;
}

export async function findConversation(ctx: Context, phone: string): Promise<Conversation | null> {
  const found = await ctx.docs.list("WA Conversation", { filters: { phone: digits(phone) }, limit: 1 });
  return found[0] ?? null;
}

/**
 * The customer with this mobile number: an exact match first, otherwise
 * the one customer whose number ends the same way. None if it's ambiguous.
 */
export async function customerFor(ctx: Context, phone: string): Promise<string | null> {
  const d = digits(phone);
  if (d.length < 6) return null;
  const candidates = await ctx.docs.list("Customer", {
    filters: [["mobile_no", "like", `%${d.slice(-4)}%`]],
    fields: ["id", "mobile_no"],
    limit: 50,
  });
  const exact = candidates.filter((c) => digits(c.mobile_no) === d);
  if (exact.length === 1) return exact[0]!.id;
  const close = candidates.filter((c) => sameNumber(c.mobile_no ?? "", d));
  return close.length === 1 ? close[0]!.id : null;
}

/** Tell open inboxes something changed (no message contents: they read it with their own permissions). */
export async function announce(ctx: Context, conversation: string): Promise<void> {
  await ctx.realtime.publish("inbox", { conversation });
}

/** Mark that only a template message can reach this customer now. */
export async function needsTemplate(ctx: Context, conversation: Conversation): Promise<void> {
  if (conversation.needs_template) return;
  await ctx.docs.update("WA Conversation", conversation.id, { needs_template: true });
  await announce(ctx, conversation.id);
}

export interface NewMessage {
  conversation: string;
  direction: "in" | "out";
  sender: "customer" | "bot" | "staff" | "system";
  body: string;
  kind?: "text" | "template" | "media" | "other";
  status: "received" | "sent" | "failed";
  wa_message_id?: string;
  sent_by?: string;
  sent_at?: string;
  error?: string;
}

/** Record a message and show it as the conversation's latest. */
export async function record(ctx: Context, message: NewMessage): Promise<Doc<"WA Message">> {
  const at = message.sent_at ?? datetime(now(ctx));
  const saved = await ctx.docs.insert({ doctype: "WA Message", kind: "text", ...message, sent_at: at });
  await ctx.docs.update("WA Conversation", message.conversation, {
    last_message: message.body.slice(0, 140),
    last_message_at: at,
  });
  await announce(ctx, message.conversation);
  return saved;
}
