// Webhook payloads as Meta sends them, signed with the test app secret.
import type { TestContext } from "@loom/plugin-test";

export const APP_SECRET = "test-app-secret";
export const VERIFY_TOKEN = "test-verify-token";
/** The business number the messages arrive at. */
export const BUSINESS = "109876543210";
export const ANN = "447700900123";
export const BOB = "447700900456";

/** A Unix timestamp (seconds) `hours` from now, as Meta sends it. */
export function at(hours = 0): string {
  return String(Math.floor(Date.now() / 1000 + hours * 3600));
}

export function text(id: string, body: string, from = ANN, timestamp = at()) {
  return { id, from, timestamp, type: "text", text: { body } };
}

export function webhook(messages: object[], statuses: object[] = [], names: Record<string, string> = { [ANN]: "Ann", [BOB]: "Bob" }): string {
  return JSON.stringify({
    object: "whatsapp_business_account",
    entry: [
      {
        id: "WABA-1",
        changes: [
          {
            field: "messages",
            value: {
              messaging_product: "whatsapp",
              metadata: { display_phone_number: "15550001111", phone_number_id: BUSINESS },
              contacts: Object.entries(names).map(([wa_id, name]) => ({ wa_id, profile: { name } })),
              messages,
              statuses,
            },
          },
        ],
      },
    ],
  });
}

/** POST a webhook body, signed as Meta signs it unless `signature` is given. */
export async function deliver(t: TestContext, body: string, signature?: string) {
  const sig = signature ?? `sha256=${await t.hmacSha256(APP_SECRET, body)}`;
  return await t.request("POST", "/webhooks/whatsapp", {
    body,
    headers: { "content-type": "application/json", "x-hub-signature-256": sig },
  });
}

/** Secrets set, and WhatsApp's API answering with these message ids in turn. */
export async function connected(t: TestContext, ...ids: string[]) {
  await t.secrets({ whatsapp_app_secret: APP_SECRET, whatsapp_token: "test-token", whatsapp_verify_token: VERIFY_TOKEN });
  const replies = (ids.length ? ids : ["wamid.out"]).map((id) => ({ status: 200, body: { messaging_product: "whatsapp", messages: [{ id }] } }));
  await t.mockHttp("graph.facebook.com", replies);
}

/** Run queued jobs until none are left (an inbound message queues its reply). */
export async function settle(t: TestContext): Promise<void> {
  for (let i = 0; i < 5; i++) {
    if ((await t.advance("1m")) === 0) return;
  }
}

/** Messages sent to WhatsApp, as { to, type, text } bodies. */
export async function sent(t: TestContext): Promise<(Record<string, unknown> & { url: string; auth?: string })[]> {
  return (await t.httpRequests()).map((r) => ({ ...(JSON.parse(r.body) as Record<string, unknown>), url: r.url, auth: r.headers["authorization"] }));
}

export async function conversation(t: TestContext, phone = ANN) {
  const [c] = await t.list("WA Conversation", { filters: { phone } });
  return c ?? null;
}

/** A conversation's messages, oldest first. */
export async function messages(t: TestContext, phone = ANN) {
  const c = await conversation(t, phone);
  if (!c) return [];
  const all = await t.list("WA Message", { filters: { conversation: c.id }, limit: 200 });
  return all.sort((a, b) => String(a.creation).localeCompare(String(b.creation)));
}
