// A test store, and what its Admin API answers.
import type { TestContext } from "@loom/plugin-test";

export const SHOP = "acme.myshopify.com";
export const TOKEN = "shpat_test";
export const CLIENT_SECRET = "test-client-secret";
export const LOCATION = "gid://shopify/Location/1";
export const API = `https://${SHOP}/admin/api/2026-10/graphql.json`;

/** Connected with a custom app's access token. */
export async function connected(t: TestContext, settings: Record<string, unknown> = {}) {
  await t.settings({ shop_domain: SHOP, ...settings });
  await t.secrets({ admin_api_token: TOKEN, client_secret: CLIENT_SECRET });
}

/** A GraphQL answer. */
export function gql(data: unknown) {
  return { status: 200, body: { data } };
}

export function userErrors(field: string, message: string, code?: string) {
  return [{ field: [field], message, code: code ?? null }];
}

/** The GraphQL requests sent, parsed. */
export async function sent(t: TestContext): Promise<{ query: string; variables: Record<string, unknown> }[]> {
  return (await t.httpRequests()).filter((r) => r.url === API).map((r) => JSON.parse(r.body));
}

export const SHOP_INFO = gql({ shop: { name: "Acme", myshopifyDomain: SHOP, currencyCode: "USD" }, location: { id: LOCATION, name: "Warehouse" } });

export function variant(n: number, available: number, extra: Record<string, unknown> = {}) {
  return {
    id: `gid://shopify/ProductVariant/${n}`,
    title: n === 1 ? "Default Title" : `Size ${n}`,
    sku: `TEE-${n}`,
    barcode: `0000${n}`,
    price: "25.00",
    updatedAt: "2026-11-20T10:00:00Z",
    product: { id: "gid://shopify/Product/10", title: "Logo tee", status: "ACTIVE" },
    inventoryItem: {
      id: `gid://shopify/InventoryItem/${n}`,
      tracked: true,
      inventoryLevel: {
        quantities: [
          { name: "available", quantity: available },
          { name: "on_hand", quantity: available + 2 },
          { name: "committed", quantity: 2 },
        ],
      },
    },
    ...extra,
  };
}

export function variantsPage(nodes: unknown[], next: string | null = null) {
  return gql({ productVariants: { pageInfo: { hasNextPage: next !== null, endCursor: next }, nodes } });
}

export function order(n: number, extra: Record<string, unknown> = {}) {
  return {
    id: `gid://shopify/Order/${n}`,
    name: `#${n}`,
    processedAt: "2026-11-21T09:30:00Z",
    updatedAt: "2026-11-21T09:31:00Z",
    cancelledAt: null,
    cancelReason: null,
    closed: false,
    displayFinancialStatus: "PAID",
    displayFulfillmentStatus: "UNFULFILLED",
    email: "ann@example.com",
    phone: null,
    note: null,
    tags: ["vip"],
    currentTotalPriceSet: { shopMoney: { amount: "50.00", currencyCode: "USD" } },
    customer: { displayName: "Ann Lee", email: "ann@example.com" },
    shippingAddress: { name: "Ann Lee", address1: "1 Main St", address2: null, city: "Springfield", province: "IL", zip: "62701", country: "United States", phone: null },
    lineItems: {
      nodes: [
        {
          id: `gid://shopify/LineItem/${n}1`,
          title: "Logo tee",
          sku: "TEE-2",
          currentQuantity: 2,
          unfulfilledQuantity: 2,
          variant: { id: "gid://shopify/ProductVariant/2" },
          originalUnitPriceSet: { shopMoney: { amount: "25.00" } },
        },
      ],
    },
    fulfillments: [],
    ...extra,
  };
}

export function ordersPage(nodes: unknown[], next: string | null = null) {
  return gql({ orders: { pageInfo: { hasNextPage: next !== null, endCursor: next }, nodes } });
}

/** An order as shipped, with one fulfilment. */
export function shipped(n: number, tracking = { company: "UPS", number: "1Z999", url: "https://ups.example/1Z999" }, status = "SUCCESS") {
  return order(n, {
    displayFulfillmentStatus: "FULFILLED",
    updatedAt: "2026-11-21T12:00:00Z",
    lineItems: {
      nodes: [{ ...order(n).lineItems.nodes[0], unfulfilledQuantity: 0 }],
    },
    fulfillments: [{ id: `gid://shopify/Fulfillment/${n}`, status, createdAt: "2026-11-21T12:00:00Z", trackingInfo: [tracking] }],
  });
}

/** Sync one order into Loom (as the order job does) and return its record. */
export async function importOrder(t: TestContext, node: unknown) {
  await t.mockHttp(SHOP, gql({ order: node }));
  await t.runJob("order", { id: (node as { id: string }).id });
  const [o] = await t.list("SHOPIFY Order", { filters: { shopify_id: (node as { id: string }).id } });
  return o;
}

/** A webhook as Shopify sends it, signed with the client secret unless `signature` is given. */
export async function deliver(t: TestContext, topic: string, body: unknown, options: { id?: string; signature?: string; shop?: string } = {}) {
  const text = JSON.stringify(body);
  const hex = await t.hmacSha256(CLIENT_SECRET, text);
  return await t.request("POST", "/webhooks", {
    body: text,
    headers: {
      "content-type": "application/json",
      "x-shopify-topic": topic,
      "x-shopify-shop-domain": options.shop ?? SHOP,
      "x-shopify-webhook-id": options.id ?? `wh-${Math.random()}`,
      "x-shopify-hmac-sha256": options.signature ?? base64(hex),
    },
  });
}

/** Hex to base64, as Shopify sends signatures. */
export function base64(hex: string): string {
  const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const bytes = hex.match(/../g)!.map((h) => parseInt(h, 16));
  let out = "";
  for (let i = 0; i < bytes.length; i += 3) {
    const n = (bytes[i] << 16) | ((bytes[i + 1] ?? 0) << 8) | (bytes[i + 2] ?? 0);
    out += chars[(n >> 18) & 63] + chars[(n >> 12) & 63] + (i + 1 < bytes.length ? chars[(n >> 6) & 63] : "=") + (i + 2 < bytes.length ? chars[n & 63] : "=");
  }
  return out;
}
