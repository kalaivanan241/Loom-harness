// Shopify → Loom: orders (with their lines and shipments) and variants
// (with stock at one location). Everything is keyed by its Shopify ID, so
// syncing the same thing twice changes nothing.
import type { Context, Doc, DocChanges } from "@loom/plugin-sdk";
import * as Q from "./queries";
import { datetime, graphql, settings } from "./shopify";

type Order = Doc<"SHOPIFY Order">;
type Variant = Doc<"SHOPIFY Variant">;

export const MANAGER_ROLE = "Shopify Manager";

// ---- What Shopify sends (only the fields asked for) ----

interface Money {
  shopMoney: { amount: string; currencyCode?: string };
}
interface VariantNode {
  id: string;
  title: string;
  sku: string | null;
  barcode: string | null;
  price: string;
  updatedAt: string;
  product: { id: string; title: string; status: string };
  inventoryItem: {
    id: string;
    tracked: boolean;
    inventoryLevel: { quantities: { name: string; quantity: number }[] } | null;
  } | null;
}
export interface OrderNode {
  id: string;
  name: string;
  processedAt: string;
  updatedAt: string;
  cancelledAt: string | null;
  cancelReason: string | null;
  closed: boolean;
  displayFinancialStatus: string | null;
  displayFulfillmentStatus: string;
  email: string | null;
  phone: string | null;
  note: string | null;
  tags: string[];
  currentTotalPriceSet: Money;
  customer: { displayName: string; email: string | null } | null;
  shippingAddress: Record<string, string | null> | null;
  lineItems: {
    nodes: {
      id: string;
      title: string;
      sku: string | null;
      currentQuantity: number;
      unfulfilledQuantity: number;
      variant: { id: string } | null;
      originalUnitPriceSet: Money;
    }[];
  };
  fulfillments: {
    id: string;
    status: string;
    createdAt: string;
    trackingInfo: { company: string | null; number: string | null; url: string | null }[];
  }[];
}
interface Page<T> {
  pageInfo: { hasNextPage: boolean; endCursor: string | null };
  nodes: T[];
}

// ---- Sync status, for the page ----

export interface Status {
  shop?: string;
  currency?: string;
  location?: { id: string; name: string };
  last_orders_sync?: string;
  last_inventory_sync?: string;
  last_error?: string | null;
  last_error_at?: string;
}

export async function status(ctx: Context): Promise<Status> {
  return (await ctx.kv.get<Status>("status")) ?? {};
}

export async function setStatus(ctx: Context, changes: Partial<Status>): Promise<void> {
  await ctx.kv.set("status", { ...(await status(ctx)), ...changes });
}

/** Check the connection and remember the store and its location. */
export async function connect(ctx: Context): Promise<Status> {
  const data = await graphql<{ shop: { name: string; currencyCode: string }; location: { id: string; name: string } | null }>(ctx, Q.SHOP);
  const chosen = settings(ctx).location_id?.trim();
  const location = chosen ? { id: chosen, name: chosen === data.location?.id ? data.location.name : chosen } : data.location;
  if (!location) throw new Error("the store has no location to keep stock at");
  await setStatus(ctx, { shop: data.shop.name, currency: data.shop.currencyCode, location, last_error: null });
  return status(ctx);
}

/** The location whose stock Loom keeps: the setting, or the store's primary one. */
export async function locationId(ctx: Context): Promise<string> {
  const chosen = settings(ctx).location_id?.trim();
  if (chosen) return chosen;
  const known = (await status(ctx)).location?.id;
  if (known) return known;
  const s = await connect(ctx);
  return s.location!.id;
}

function threshold(ctx: Context): number {
  const t = Number(settings(ctx).low_stock_threshold);
  return Number.isFinite(t) && t > 0 ? t : 5;
}

// ---- Variants ----

function quantity(node: VariantNode, name: string): number {
  return node.inventoryItem?.inventoryLevel?.quantities.find((q) => q.name === name)?.quantity ?? 0;
}

/** Store one variant; tell the Shopify Manager role when it runs low. */
export async function saveVariant(ctx: Context, node: VariantNode, location: string): Promise<Variant> {
  const tracked = Boolean(node.inventoryItem?.tracked);
  const available = quantity(node, "available");
  const low = tracked && available < threshold(ctx);
  const title = node.title && node.title !== "Default Title" ? `${node.product.title} — ${node.title}` : node.product.title;
  const fields: DocChanges<"SHOPIFY Variant"> = {
    title,
    product_title: node.product.title,
    variant_title: node.title,
    sku: node.sku ?? "",
    barcode: node.barcode ?? "",
    price: node.price,
    product_status: node.product.status,
    product_id: node.product.id,
    inventory_item_id: node.inventoryItem?.id ?? "",
    location_id: location,
    tracked,
    available,
    on_hand: quantity(node, "on_hand"),
    committed: quantity(node, "committed"),
    low_stock: low,
    shopify_updated_at: datetime(node.updatedAt),
    synced_at: datetime(ctx.date.now()),
  };
  const [existing] = await ctx.docs.list("SHOPIFY Variant", { filters: { shopify_id: node.id }, limit: 1 });
  if (!existing) return await ctx.docs.insert({ doctype: "SHOPIFY Variant", shopify_id: node.id, ...fields });
  const saved = await ctx.docs.update("SHOPIFY Variant", existing.id, fields);
  if (low && !existing.low_stock) await lowStock(ctx, saved);
  return saved;
}

async function lowStock(ctx: Context, v: Variant): Promise<void> {
  try {
    await ctx.notify.send({
      role: MANAGER_ROLE,
      title: `Low on stock: ${v.title}`,
      body: `${v.available ?? 0} available${v.sku ? ` (SKU ${v.sku})` : ""}.`,
      link: `/app/p/shopify/store?tab=inventory&q=${encodeURIComponent(v.sku || v.title || "")}`,
    });
  } catch (e) {
    // Notifications are optional (notify@1); the stock is saved either way.
    await ctx.log.warn("couldn't send the low stock notification", { error: String(e) });
  }
}

/** Refresh one variant from Shopify. */
export async function refreshVariant(ctx: Context, gid: string): Promise<Variant | null> {
  const location = await locationId(ctx);
  const data = await graphql<{ productVariant: VariantNode | null }>(ctx, Q.VARIANT_BY_ID, { id: gid, location });
  if (!data.productVariant) {
    await markGone(ctx, { shopify_id: gid });
    return null;
  }
  return saveVariant(ctx, data.productVariant, location);
}

/** Variants Shopify no longer has keep their history, marked DELETED. */
async function markGone(ctx: Context, filters: { shopify_id: string } | { product_id: string }, keep: string[] = []): Promise<void> {
  const rows = await ctx.docs.list("SHOPIFY Variant", { filters, limit: 500 });
  for (const v of rows) {
    if (!keep.includes(v.shopify_id ?? "") && v.product_status !== "DELETED") {
      await ctx.docs.update("SHOPIFY Variant", v.id, { product_status: "DELETED", low_stock: false });
    }
  }
}

/** All of a product's variants, after a product webhook. */
export async function refreshProduct(ctx: Context, productGid: string): Promise<number> {
  const location = await locationId(ctx);
  const seen: string[] = [];
  let cursor: string | null = null;
  do {
    const data: { productVariants: Page<VariantNode> } = await graphql(ctx, Q.VARIANTS, {
      cursor,
      query: `product_id:${productGid.slice(productGid.lastIndexOf("/") + 1)}`,
      location,
    });
    for (const node of data.productVariants.nodes) {
      await saveVariant(ctx, node, location);
      seen.push(node.id);
    }
    cursor = data.productVariants.pageInfo.hasNextPage ? data.productVariants.pageInfo.endCursor : null;
  } while (cursor);
  await markGone(ctx, { product_id: productGid }, seen);
  return seen.length;
}

// ---- Orders ----

function address(a: Record<string, string | null> | null): string {
  if (!a) return "";
  const cityLine = [a.city, a.province, a.zip].filter(Boolean).join(" ");
  return [a.name, a.address1, a.address2, cityLine, a.country, a.phone].filter(Boolean).join("\n");
}

function orderStatus(node: OrderNode): "open" | "closed" | "cancelled" {
  if (node.cancelledAt) return "cancelled";
  return node.closed ? "closed" : "open";
}

/** Store one order with its lines and shipments. */
export async function saveOrder(ctx: Context, node: OrderNode): Promise<Order> {
  const lines = node.lineItems.nodes;
  const fields: DocChanges<"SHOPIFY Order"> = {
    order_number: node.name,
    customer_name: node.customer?.displayName ?? node.shippingAddress?.name ?? "",
    email: node.email ?? node.customer?.email ?? "",
    phone: node.phone ?? "",
    ordered_at: datetime(node.processedAt),
    status: orderStatus(node),
    financial_status: node.displayFinancialStatus ?? "",
    fulfillment_status: node.displayFulfillmentStatus,
    total: node.currentTotalPriceSet.shopMoney.amount,
    currency: node.currentTotalPriceSet.shopMoney.currencyCode ?? "",
    lines: lines.map((l) => ({
      title: l.title,
      sku: l.sku ?? "",
      quantity: l.currentQuantity,
      unfulfilled: l.unfulfilledQuantity,
      price: l.originalUnitPriceSet.shopMoney.amount,
      variant_id: l.variant?.id ?? "",
      shopify_id: l.id,
    })),
    items_count: lines.reduce((n, l) => n + l.currentQuantity, 0),
    unfulfilled_count: lines.reduce((n, l) => n + l.unfulfilledQuantity, 0),
    shipping_address: address(node.shippingAddress),
    note: node.note ?? "",
    tags: node.tags.join(", "),
    cancel_reason: node.cancelReason ?? "",
    shopify_updated_at: datetime(node.updatedAt),
    synced_at: datetime(ctx.date.now()),
  };
  const [existing] = await ctx.docs.list("SHOPIFY Order", { filters: { shopify_id: node.id }, limit: 1 });
  const order = existing
    ? await ctx.docs.update("SHOPIFY Order", existing.id, fields)
    : await ctx.docs.insert({ doctype: "SHOPIFY Order", shopify_id: node.id, ...fields });
  for (const f of node.fulfillments) {
    const tracking = f.trackingInfo[0] ?? { company: null, number: null, url: null };
    const shipment: DocChanges<"SHOPIFY Shipment"> = {
      shopify_order: order.id,
      order_number: node.name,
      status: f.status,
      shipped_at: datetime(f.createdAt),
      tracking_company: tracking.company ?? "",
      tracking_number: tracking.number ?? "",
      tracking_url: tracking.url ?? "",
    };
    const [known] = await ctx.docs.list("SHOPIFY Shipment", { filters: { shopify_id: f.id }, limit: 1 });
    if (known) await ctx.docs.update("SHOPIFY Shipment", known.id, shipment);
    else await ctx.docs.insert({ doctype: "SHOPIFY Shipment", shopify_id: f.id, ...shipment });
  }
  return order;
}

/** Refresh one order from Shopify; a deleted one is kept, marked deleted. */
export async function refreshOrder(ctx: Context, gid: string): Promise<Order | null> {
  const data = await graphql<{ order: OrderNode | null }>(ctx, Q.ORDER_BY_ID, { id: gid });
  if (data.order) return saveOrder(ctx, data.order);
  const [existing] = await ctx.docs.list("SHOPIFY Order", { filters: { shopify_id: gid }, limit: 1 });
  if (existing && existing.status !== "deleted") return ctx.docs.update("SHOPIFY Order", existing.id, { status: "deleted" });
  return existing ?? null;
}

// ---- Paged syncs, one page per job ----

export interface SyncJob {
  cursor?: string | null;
  /** Shopify search: only what changed since. */
  since?: string | null;
  /** The newest change seen so far in this run. */
  newest?: string | null;
}

const LOCK_SECONDS = 15 * 60;

/** Start a sync unless one is running; `full` starts from the beginning. */
export async function startSync(ctx: Context, what: "orders" | "inventory", full = false): Promise<boolean> {
  if (full) await ctx.kv.delete(`since:${what}`);
  if (await ctx.kv.get(`running:${what}`)) return false;
  await ctx.kv.set(`running:${what}`, true, { ttl: LOCK_SECONDS });
  await ctx.queue.enqueue(what === "orders" ? "sync_orders" : "sync_inventory", {}, { dedupeKey: `sync:${what}` });
  return true;
}

function later(a: string | null | undefined, b: string | null | undefined): string | null {
  if (!a) return b ?? null;
  if (!b) return a;
  return Date.parse(a) >= Date.parse(b) ? a : b;
}

async function finish(ctx: Context, what: "orders" | "inventory", newest: string | null | undefined, startedFrom: string | null | undefined) {
  const since = later(newest, startedFrom);
  if (since) await ctx.kv.set(`since:${what}`, since);
  await ctx.kv.delete(`running:${what}`);
  await setStatus(ctx, what === "orders" ? { last_orders_sync: ctx.date.now() } : { last_inventory_sync: ctx.date.now() });
}

async function failed(ctx: Context, what: "orders" | "inventory", e: unknown): Promise<never> {
  await setStatus(ctx, { last_error: `${what}: ${e instanceof Error ? e.message : String(e)}`, last_error_at: ctx.date.now() });
  throw e;
}

export async function syncOrders(ctx: Context, job: SyncJob): Promise<number> {
  const days = Number(settings(ctx).order_days) > 0 ? Number(settings(ctx).order_days) : 60;
  const since = job.since ?? (await ctx.kv.get<string>("since:orders")) ?? `${ctx.date.addDays(ctx.date.today(), -days)}T00:00:00Z`;
  try {
    const data: { orders: Page<OrderNode> } = await graphql(ctx, Q.ORDERS, { cursor: job.cursor ?? null, query: `updated_at:>='${since}'` });
    let newest = job.newest ?? null;
    for (const node of data.orders.nodes) {
      await saveOrder(ctx, node);
      newest = later(newest, node.updatedAt);
    }
    const next = data.orders.pageInfo;
    if (next.hasNextPage && next.endCursor) {
      await ctx.queue.enqueue("sync_orders", { cursor: next.endCursor, since, newest }, { dedupeKey: `sync:orders:${next.endCursor}` });
    } else {
      await finish(ctx, "orders", newest, since);
    }
    return data.orders.nodes.length;
  } catch (e) {
    return failed(ctx, "orders", e);
  }
}

/**
 * Every variant, page by page. Stock changes (a sale, say) don't change a
 * variant's updatedAt, so this always reads them all; webhooks keep stock
 * current in between.
 */
export async function syncInventory(ctx: Context, job: SyncJob): Promise<number> {
  try {
    const location = await locationId(ctx);
    const data: { productVariants: Page<VariantNode> } = await graphql(ctx, Q.VARIANTS, {
      cursor: job.cursor ?? null,
      query: null,
      location,
    });
    for (const node of data.productVariants.nodes) await saveVariant(ctx, node, location);
    const next = data.productVariants.pageInfo;
    if (next.hasNextPage && next.endCursor) {
      await ctx.queue.enqueue("sync_inventory", { cursor: next.endCursor }, { dedupeKey: `sync:inventory:${next.endCursor}` });
    } else {
      await finish(ctx, "inventory", null, null);
    }
    return data.productVariants.nodes.length;
  } catch (e) {
    return failed(ctx, "inventory", e);
  }
}
