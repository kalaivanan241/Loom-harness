// What staff do from the Shopify page. Every route first reads the record
// as the person asking, so only those who may (Shopify Manager or System
// Manager) reach Shopify; then it changes Shopify and syncs the record back.
import type { Context, Doc } from "@loom/plugin-sdk";
import * as Q from "./queries";
import { check, graphql, ShopifyError, type UserError } from "./shopify";
import { locationId, refreshOrder, refreshVariant } from "./sync";

type Order = Doc<"SHOPIFY Order">;
type Shipment = Doc<"SHOPIFY Shipment">;

/** A request the page made wrongly, answered with 400. */
export class BadRequest extends Error {}
/** Shopify can't do it in the record's state, answered with 409. */
export class Conflict extends Error {}

function text(value: unknown, max = 255): string {
  return String(value ?? "")
    .trim()
    .slice(0, max);
}

function trackingInput(body: Record<string, unknown>) {
  const tracking: Record<string, string> = {};
  const number = text(body.tracking_number);
  const company = text(body.tracking_company);
  const url = text(body.tracking_url, 1000);
  if (url && !/^https?:\/\//.test(url)) throw new BadRequest("the tracking link must start with https://");
  if (number) tracking.number = number;
  if (company) tracking.company = company;
  if (url) tracking.url = url;
  return tracking;
}

// ---- Orders ----

interface FulfillmentOrderNode {
  id: string;
  status: string;
  supportedActions: { action: string }[];
  assignedLocation: { location: { id: string } | null } | null;
}

/** Ship everything left on the order, with tracking; one fulfilment per location. */
export async function fulfill(ctx: Context, order: Order, body: Record<string, unknown>): Promise<Order | null> {
  if (order.status === "cancelled") throw new Conflict("a cancelled order can't be shipped");
  const tracking = trackingInput(body);
  const data = await graphql<{ order: { fulfillmentOrders: { nodes: FulfillmentOrderNode[] } } | null }>(ctx, Q.FULFILLMENT_ORDERS, {
    id: order.shopify_id,
  });
  const open = (data.order?.fulfillmentOrders.nodes ?? []).filter((f) => f.supportedActions.some((a) => a.action === "CREATE_FULFILLMENT"));
  if (open.length === 0) throw new Conflict(`${order.order_number} has nothing left to ship`);
  const byLocation = new Map<string, string[]>();
  for (const f of open) {
    const at = f.assignedLocation?.location?.id ?? "";
    byLocation.set(at, [...(byLocation.get(at) ?? []), f.id]);
  }
  for (const ids of byLocation.values()) {
    const fulfillment: Record<string, unknown> = {
      lineItemsByFulfillmentOrder: ids.map((id) => ({ fulfillmentOrderId: id })),
      notifyCustomer: body.notify_customer === true,
    };
    if (Object.keys(tracking).length > 0) fulfillment.trackingInfo = tracking;
    const r = await graphql<{ fulfillmentCreate: { userErrors: UserError[] } }>(ctx, Q.FULFILL, { fulfillment });
    check(r.fulfillmentCreate.userErrors);
  }
  return refreshOrder(ctx, order.shopify_id ?? "");
}

export async function markPaid(ctx: Context, order: Order) {
  const r = await graphql<{ orderMarkAsPaid: { userErrors: UserError[] } }>(ctx, Q.MARK_PAID, { id: order.shopify_id });
  check(r.orderMarkAsPaid.userErrors);
  return refreshOrder(ctx, order.shopify_id ?? "");
}

export async function close(ctx: Context, order: Order) {
  const r = await graphql<{ orderClose: { userErrors: UserError[] } }>(ctx, Q.CLOSE, { id: order.shopify_id });
  check(r.orderClose.userErrors);
  return refreshOrder(ctx, order.shopify_id ?? "");
}

export async function open(ctx: Context, order: Order) {
  const r = await graphql<{ orderOpen: { userErrors: UserError[] } }>(ctx, Q.OPEN, { id: order.shopify_id });
  check(r.orderOpen.userErrors);
  return refreshOrder(ctx, order.shopify_id ?? "");
}

/** Replace the order's note and tags in Shopify. */
export async function note(ctx: Context, order: Order, body: Record<string, unknown>) {
  const input: Record<string, unknown> = { id: order.shopify_id };
  if (body.note !== undefined) input.note = text(body.note, 5000);
  if (body.tags !== undefined) {
    const tags = Array.isArray(body.tags) ? body.tags : String(body.tags).split(",");
    input.tags = tags.map((t) => text(t, 40)).filter(Boolean);
  }
  if (Object.keys(input).length === 1) throw new BadRequest("send a note or tags");
  const r = await graphql<{ orderUpdate: { userErrors: UserError[] } }>(ctx, Q.UPDATE_ORDER, { input });
  check(r.orderUpdate.userErrors);
  return refreshOrder(ctx, order.shopify_id ?? "");
}

export const CANCEL_REASONS = ["CUSTOMER", "DECLINED", "FRAUD", "INVENTORY", "STAFF", "OTHER"];

/**
 * Cancel in Shopify. It finishes in the background there, so the order is
 * synced again shortly after.
 */
export async function cancel(ctx: Context, order: Order, body: Record<string, unknown>) {
  if (order.status === "cancelled") throw new Conflict(`${order.order_number} is already cancelled`);
  const reason = text(body.reason || "OTHER").toUpperCase();
  if (!CANCEL_REASONS.includes(reason)) throw new BadRequest(`the reason must be one of ${CANCEL_REASONS.join(", ")}`);
  const variables: Record<string, unknown> = {
    id: order.shopify_id,
    reason,
    restock: body.restock !== false,
    notify: body.notify_customer === true,
    note: text(body.staff_note) || null,
    refundMethod: body.refund === true ? { originalPaymentMethodsRefund: true } : null,
  };
  const r = await graphql<{ orderCancel: { job: { id: string } | null; orderCancelUserErrors: UserError[] } }>(ctx, Q.CANCEL_ORDER, variables);
  check(r.orderCancel.orderCancelUserErrors);
  await ctx.queue.enqueue("order", { id: order.shopify_id }, { delay: 10, dedupeKey: `order:${order.shopify_id}:cancel` });
  return { cancelling: true, order: order.id };
}

// ---- Shipments ----

export async function updateTracking(ctx: Context, shipment: Shipment, body: Record<string, unknown>) {
  const tracking = trackingInput(body);
  if (Object.keys(tracking).length === 0) throw new BadRequest("send a tracking number, carrier or link");
  const r = await graphql<{ fulfillmentTrackingInfoUpdate: { userErrors: UserError[] } }>(ctx, Q.UPDATE_TRACKING, {
    id: shipment.shopify_id,
    tracking,
    notify: body.notify_customer === true,
  });
  check(r.fulfillmentTrackingInfoUpdate.userErrors);
  return syncShipmentOrder(ctx, shipment);
}

export async function cancelShipment(ctx: Context, shipment: Shipment) {
  if (shipment.status === "CANCELLED") throw new Conflict("this shipment is already cancelled");
  const r = await graphql<{ fulfillmentCancel: { userErrors: UserError[] } }>(ctx, Q.CANCEL_FULFILLMENT, { id: shipment.shopify_id });
  check(r.fulfillmentCancel.userErrors);
  return syncShipmentOrder(ctx, shipment);
}

async function syncShipmentOrder(ctx: Context, shipment: Shipment) {
  const order = shipment.shopify_order ? await ctx.docs.get("SHOPIFY Order", shipment.shopify_order) : null;
  if (order?.shopify_id) await refreshOrder(ctx, order.shopify_id);
  const [fresh] = await ctx.docs.list("SHOPIFY Shipment", { filters: { shopify_id: shipment.shopify_id ?? "" }, limit: 1 });
  return fresh ?? shipment;
}

// ---- Stock ----

export const ADJUST_REASONS = ["correction", "received", "damaged", "shrinkage", "restock", "cycle_count_available", "other"];

/** What Shopify has available now at Loom's location. */
async function liveAvailable(ctx: Context, item: string, location: string): Promise<number> {
  const data = await graphql<{
    inventoryItem: { tracked: boolean; inventoryLevel: { quantities: { name: string; quantity: number }[] } | null } | null;
  }>(ctx, Q.INVENTORY_LEVEL, { item, location });
  if (!data.inventoryItem) throw new Conflict("Shopify no longer has this item");
  if (!data.inventoryItem.tracked) throw new Conflict("Shopify doesn't track stock for this item; turn on Track quantity first");
  const level = data.inventoryItem.inventoryLevel;
  if (!level) throw new Conflict("this item isn't stocked at the location Loom uses");
  return level.quantities.find((q) => q.name === "available")?.quantity ?? 0;
}

/**
 * Change what's available by `delta` (or to `target`). Shopify checks the
 * quantity it changes from, so a sale at the same moment isn't overwritten:
 * on a clash this reads the new quantity and tries once more.
 */
export async function changeStock(
  ctx: Context,
  variant: Doc<"SHOPIFY Variant">,
  change: { delta?: number; target?: number },
  reason: string,
): Promise<Doc<"SHOPIFY Variant"> | null> {
  if (!ADJUST_REASONS.includes(reason)) throw new BadRequest(`the reason must be one of ${ADJUST_REASONS.join(", ")}`);
  const item = variant.inventory_item_id;
  if (!item) throw new Conflict("Shopify doesn't track stock for this variant");
  const location = await locationId(ctx);
  for (let attempt = 0; ; attempt++) {
    const from = await liveAvailable(ctx, item, location);
    const delta = change.target !== undefined ? change.target - from : (change.delta ?? 0);
    if (delta === 0) break;
    const r = await graphql<{ inventoryAdjustQuantities: { userErrors: UserError[] } }>(ctx, Q.ADJUST, {
      input: {
        reason,
        name: "available",
        changes: [{ delta, inventoryItemId: item, locationId: location, changeFromQuantity: from }],
      },
      key: ctx.crypto.randomId(),
    });
    const errors = r.inventoryAdjustQuantities.userErrors;
    if (attempt === 0 && errors.some((e) => e.code === "CHANGE_FROM_QUANTITY_STALE")) continue;
    check(errors);
    break;
  }
  return refreshVariant(ctx, variant.shopify_id ?? "");
}

export function integer(value: unknown, what: string): number {
  const n = Number(value);
  if (!Number.isInteger(n)) throw new BadRequest(`${what} must be a whole number`);
  if (Math.abs(n) > 1_000_000) throw new BadRequest(`${what} is too large`);
  return n;
}

export { ShopifyError };
