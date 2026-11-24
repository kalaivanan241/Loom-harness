// Talking to Shopify's Admin GraphQL API: which store, the access token,
// queries and their errors, and webhook signatures.
import type { Context } from "@loom/plugin-sdk";

export const DEFAULT_API_VERSION = "2026-10";

interface Settings {
  shop_domain?: string;
  client_id?: string;
  location_id?: string;
  low_stock_threshold?: number;
  order_days?: number;
  api_version?: string;
}

export function settings(ctx: Context): Settings {
  return ctx.settings as Settings;
}

/** The store isn't set up yet (no address or no credentials). */
export class NotConnected extends Error {
  constructor(message: string) {
    super(message);
    this.name = "NotConnected";
  }
}

/** Shopify refused the request or answered with errors. */
export class ShopifyError extends Error {
  constructor(
    message: string,
    readonly status = 0,
  ) {
    super(message);
    this.name = "ShopifyError";
  }
}

/** Over Shopify's rate limit: the job throws and is retried later. */
export class Throttled extends ShopifyError {
  constructor() {
    super("Shopify's rate limit was reached; it will be retried", 429);
    this.name = "Throttled";
  }
}

/** "acme", "acme.myshopify.com" or "https://acme.myshopify.com/" → "acme.myshopify.com". */
export function shopDomain(value: string | null | undefined): string | null {
  let d = String(value ?? "")
    .trim()
    .toLowerCase()
    .replace(/^https?:\/\//, "")
    .replace(/\/.*$/, "");
  if (d && !d.includes(".")) d = `${d}.myshopify.com`;
  return /^[a-z0-9][a-z0-9-]*\.myshopify\.com$/.test(d) ? d : null;
}

export function store(ctx: Context): string {
  const s = settings(ctx).shop_domain;
  const domain = shopDomain(s);
  if (!domain) {
    throw new NotConnected(
      s ? `"${s}" isn't a myshopify.com address` : "set your store's address (acme.myshopify.com) in the Shopify settings",
    );
  }
  return domain;
}

// Tokens from the client credentials grant last a day; each runtime keeps
// the one it got (never in storage, where an export would include it).
let cached: { key: string; token: string; until: number } | null = null;

/** The Admin API access token: a custom app's, or one from the client credentials grant. */
export async function accessToken(ctx: Context): Promise<string> {
  const fixed = await ctx.secrets.get("admin_api_token");
  if (fixed) return fixed;
  const domain = store(ctx);
  const clientId = settings(ctx).client_id?.trim();
  const secret = await ctx.secrets.get("client_secret");
  if (!clientId || !secret) {
    throw new NotConnected(
      "set an Admin API access token (secret admin_api_token), or your app's Client ID in the settings and its client secret (secret client_secret)",
    );
  }
  const key = `${domain}|${clientId}`;
  const now = Date.parse(ctx.date.now());
  if (cached && cached.key === key && cached.until > now) return cached.token;
  const body = `grant_type=client_credentials&client_id=${encodeURIComponent(clientId)}&client_secret=${encodeURIComponent(secret)}`;
  const res = await ctx.http.fetch(`https://${domain}/admin/oauth/access_token`, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
    body,
    timeout: 30,
  });
  const json = res.json as { access_token?: string; expires_in?: number; error_description?: string; error?: string } | null;
  if (!res.ok || !json?.access_token) {
    const why = json?.error_description ?? json?.error ?? (res.body ?? "").slice(0, 200);
    throw new ShopifyError(`Shopify didn't give an access token (${res.status}): ${why}`, res.status);
  }
  // Renew five minutes early.
  cached = { key, token: json.access_token, until: now + Math.max(60, (json.expires_in ?? 86399) - 300) * 1000 };
  return json.access_token;
}

interface GraphQLResponse<T> {
  data?: T;
  errors?: { message?: string; extensions?: { code?: string } }[] | string;
}

/** Run a query or mutation; throws ShopifyError (or Throttled) on failure. */
export async function graphql<T>(ctx: Context, query: string, variables: Record<string, unknown> = {}): Promise<T> {
  const domain = store(ctx);
  const version = settings(ctx).api_version?.trim() || DEFAULT_API_VERSION;
  const token = await accessToken(ctx);
  const res = await ctx.http.fetch(`https://${domain}/admin/api/${version}/graphql.json`, {
    method: "POST",
    headers: { "content-type": "application/json", accept: "application/json", "x-shopify-access-token": token },
    body: { query, variables },
    timeout: 30,
  });
  const json = res.json as GraphQLResponse<T> | null;
  if (res.status === 429) throw new Throttled();
  if (res.status === 401 || res.status === 403) {
    throw new ShopifyError(`Shopify refused the access token (${res.status}): check it and the app's access scopes`, res.status);
  }
  if (!res.ok) {
    const why = typeof json?.errors === "string" ? json.errors : (res.body ?? "").slice(0, 200);
    throw new ShopifyError(`Shopify answered ${res.status}: ${why}`, res.status);
  }
  const errors = Array.isArray(json?.errors) ? json.errors : [];
  if (errors.some((e) => e.extensions?.code === "THROTTLED")) throw new Throttled();
  if (errors.length > 0) {
    throw new ShopifyError(errors.map((e) => e.message ?? "unknown error").join("; "), res.status);
  }
  if (!json?.data) throw new ShopifyError("Shopify sent no data", res.status);
  return json.data;
}

export interface UserError {
  field?: string[] | null;
  message: string;
  code?: string | null;
}

/** A mutation's userErrors as one error. */
export function check(errors: UserError[] | null | undefined): void {
  if (errors && errors.length > 0) {
    throw new ShopifyError(errors.map((e) => e.message).join("; "), 422);
  }
}

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/** Hex as base64: Shopify's signatures are base64, ctx.crypto's HMAC is hex. */
export function hexToBase64(hex: string): string {
  const bytes: number[] = [];
  for (let i = 0; i + 1 < hex.length; i += 2) bytes.push(parseInt(hex.slice(i, i + 2), 16));
  let out = "";
  for (let i = 0; i < bytes.length; i += 3) {
    const [a, b, c] = [bytes[i], bytes[i + 1], bytes[i + 2]];
    const n = (a << 16) | ((b ?? 0) << 8) | (c ?? 0);
    out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63];
    out += b === undefined ? "=" : B64[(n >> 6) & 63];
    out += c === undefined ? "=" : B64[n & 63];
  }
  return out;
}

/** Whether `signature` (X-Shopify-Hmac-Sha256) is the HMAC of the raw body with `secret`. */
export function signatureValid(ctx: Context, secret: string | null, body: string | null, signature: string | undefined): boolean {
  if (!secret || body === null || !signature) return false;
  return ctx.crypto.timingSafeEqual(hexToBase64(ctx.crypto.hmacSha256(secret, body)), signature.trim());
}

/** An ISO time as a Datetime field's value. */
export function datetime(iso: string | null | undefined): string | undefined {
  if (!iso) return undefined;
  const t = Date.parse(iso);
  return Number.isNaN(t) ? undefined : new Date(t).toISOString().slice(0, 19).replace("T", " ");
}

/** The numeric part of a Shopify ID: "gid://shopify/Order/123" → "123". */
export function legacyId(gid: string): string {
  return gid.slice(gid.lastIndexOf("/") + 1);
}

/** Read and write responses for the page and other routes. */
export function errorResponse(e: unknown) {
  if (e instanceof NotConnected) return { status: 409, body: { error: e.message, not_connected: true } };
  if (e instanceof ShopifyError) return { status: e.status === 422 ? 422 : 502, body: { error: e.message } };
  throw e;
}
