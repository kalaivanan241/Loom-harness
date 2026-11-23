// Meta's WhatsApp Cloud API (graph.facebook.com): webhook signatures and
// sending messages.
import type { Context } from "@loom/plugin-sdk";

/** Messages longer than this are cut (WhatsApp allows 4,096 characters). */
export const MAX_TEXT = 1500;

/**
 * Whether `X-Hub-Signature-256` ("sha256=<hex>") is the HMAC of the raw
 * body with the app secret. The raw body, not re-serialised JSON: any
 * difference in spacing breaks the signature.
 */
export function signatureValid(ctx: Context, appSecret: string | null, rawBody: string | null, header: string | undefined): boolean {
  if (!appSecret || rawBody === null || !header?.startsWith("sha256=")) return false;
  const expected = ctx.crypto.hmacSha256(appSecret, rawBody);
  return ctx.crypto.timingSafeEqual(expected, header.slice("sha256=".length).toLowerCase());
}

export class GraphError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message);
    this.name = "GraphError";
  }
}

/** POST a message from the business number `phoneNumberId`; returns WhatsApp's message id. */
export async function sendMessage(ctx: Context, phoneNumberId: string, payload: Record<string, unknown>): Promise<string> {
  const token = await ctx.secrets.get("whatsapp_token");
  if (!token) throw new GraphError("set the plugin's whatsapp_token secret", 0);
  const version = String(ctx.settings.get().graph_version ?? "") || "v21.0";
  const res = await ctx.http.fetch(`https://graph.facebook.com/${version}/${encodeURIComponent(phoneNumberId)}/messages`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
    body: { messaging_product: "whatsapp", ...payload },
  });
  const json = res.json as { messages?: { id?: string }[]; error?: { message?: string } } | null;
  if (!res.ok) throw new GraphError(json?.error?.message ?? `WhatsApp answered ${res.status}`, res.status);
  const id = json?.messages?.[0]?.id;
  if (!id) throw new GraphError("WhatsApp didn't return a message id", res.status);
  return id;
}

export function textPayload(to: string, text: string): Record<string, unknown> {
  return { to, type: "text", text: { body: text.slice(0, MAX_TEXT), preview_url: false } };
}

export function templatePayload(to: string, template: string, language: string, parameters: string[]): Record<string, unknown> {
  const components = parameters.length
    ? [{ type: "body", parameters: parameters.map((text) => ({ type: "text", text })) }]
    : [];
  return { to, type: "template", template: { name: template, language: { code: language }, components } };
}
