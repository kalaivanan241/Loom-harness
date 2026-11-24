import { definePlugin, type Context, type Doc, type DocTypeName, type Request } from "@loom/plugin-sdk";
import * as actions from "./actions";
import { BadRequest, Conflict } from "./actions";
import { errorResponse, signatureValid, store } from "./shopify";
import {
  connect,
  refreshOrder,
  refreshProduct,
  refreshVariant,
  startSync,
  status,
  syncInventory,
  syncOrders,
  type SyncJob,
} from "./sync";

// What a webhook's body carries, by topic (only what's used).
interface WebhookBody {
  admin_graphql_api_id?: string;
  id?: number;
  order_id?: number;
  inventory_item_id?: number;
}

/** Topics → the job that syncs what changed. */
function jobFor(topic: string, body: WebhookBody): { name: string; id: string } | null {
  if (topic.startsWith("orders/")) {
    const id = body.admin_graphql_api_id ?? (body.id ? `gid://shopify/Order/${body.id}` : "");
    return id ? { name: "order", id } : null;
  }
  if (topic.startsWith("fulfillments/") || topic.startsWith("refunds/")) {
    return body.order_id ? { name: "order", id: `gid://shopify/Order/${body.order_id}` } : null;
  }
  if (topic.startsWith("products/")) {
    const id = body.admin_graphql_api_id ?? (body.id ? `gid://shopify/Product/${body.id}` : "");
    return id ? { name: "product", id } : null;
  }
  if (topic.startsWith("inventory_levels/")) {
    return body.inventory_item_id ? { name: "inventory_item", id: `gid://shopify/InventoryItem/${body.inventory_item_id}` } : null;
  }
  return null;
}

function failure(e: unknown) {
  if (e instanceof BadRequest) return { status: 400, body: { error: e.message } };
  if (e instanceof Conflict) return { status: 409, body: { error: e.message } };
  return errorResponse(e);
}

function body(req: Request): Record<string, unknown> {
  const j = req.json;
  return j && typeof j === "object" && !Array.isArray(j) ? (j as Record<string, unknown>) : {};
}

export default definePlugin({
  setup(ctx: Context) {
    // ---- Shopify → Loom ----

    // Shopify signs each webhook with the app's secret: check it over the
    // raw body, note the delivery and queue a sync of what changed. Shopify
    // waits five seconds at most, so nothing slow happens here.
    ctx.api.post(
      "/webhooks",
      async (req) => {
        const secret = (await ctx.secrets.get("webhook_secret")) ?? (await ctx.secrets.get("client_secret"));
        if (!signatureValid(ctx, secret, req.body, req.headers["x-shopify-hmac-sha256"])) {
          return { status: 401, body: "bad signature" };
        }
        const shop = req.headers["x-shopify-shop-domain"];
        try {
          if (shop && shop !== store(ctx)) return { status: 200, body: "not this store" };
        } catch {
          return { status: 200, body: "not connected" };
        }
        // Shopify delivers again when unsure; each delivery has its own id.
        const delivery = req.headers["x-shopify-webhook-id"];
        if (delivery) {
          if (await ctx.kv.get(`webhook:${delivery}`)) return { status: 200, body: "already had it" };
          await ctx.kv.set(`webhook:${delivery}`, true, { ttl: 3 * 24 * 3600 });
        }
        let parsed: WebhookBody = {};
        try {
          parsed = JSON.parse(req.body ?? "{}") as WebhookBody;
        } catch {
          return { status: 400, body: "expected JSON" };
        }
        const job = jobFor(req.headers["x-shopify-topic"] ?? "", parsed);
        // Bursts of changes to one record are synced once.
        if (job) await ctx.queue.enqueue(job.name, { id: job.id }, { dedupeKey: `${job.name}:${job.id}` });
        return { status: 200, body: "ok" };
      },
      { auth: "public" },
    );

    ctx.queue.handle<{ id: string }>("order", async ({ id }) => {
      await refreshOrder(ctx, id);
    });
    ctx.queue.handle<{ id: string }>("product", async ({ id }) => {
      await refreshProduct(ctx, id);
    });
    ctx.queue.handle<{ id: string }>("inventory_item", async ({ id }) => {
      const variants = await ctx.docs.list("SHOPIFY Variant", { filters: { inventory_item_id: id }, limit: 10 });
      for (const v of variants) await refreshVariant(ctx, v.shopify_id ?? "");
    });
    ctx.queue.handle<SyncJob>("sync_orders", async (job) => {
      await syncOrders(ctx, job);
    });
    ctx.queue.handle<SyncJob>("sync_inventory", async (job) => {
      await syncInventory(ctx, job);
    });

    // Webhooks can be missed, so sync anyway: orders that changed every 10
    // minutes, all stock every hour. Only once someone connected the store
    // (Sync now on the Store tab).
    const connectedOnce = async () => Boolean(ctx.settings.shop_domain) && Boolean((await status(ctx)).shop);
    ctx.scheduler.every("orders", "10m", async () => {
      if (await connectedOnce()) await startSync(ctx, "orders");
    });
    ctx.scheduler.every("inventory", "1h", async () => {
      if (await connectedOnce()) await startSync(ctx, "inventory");
    });

    // ---- The page's routes ----

    /** The record, read as the person: others get 403 and never reach Shopify. */
    async function record<T extends DocTypeName>(doctype: T, id: string | undefined): Promise<Doc<T> | null> {
      return id ? await ctx.docs.get(doctype, id) : null;
    }

    ctx.api.get("/status", async () => {
      await ctx.docs.count("SHOPIFY Order");
      let shop: string | null = null;
      try {
        shop = store(ctx);
      } catch {
        // Not set up yet.
      }
      const connected = Boolean(shop) && (Boolean(await ctx.secrets.get("admin_api_token")) || Boolean(await ctx.secrets.get("client_secret")));
      return {
        store: shop,
        connected,
        webhooks: Boolean(await ctx.secrets.get("webhook_secret")) || Boolean(await ctx.secrets.get("client_secret")),
        webhook_path: "/api/public/shopify/webhooks",
        ...(await status(ctx)),
        orders: await ctx.docs.count("SHOPIFY Order"),
        variants: await ctx.docs.count("SHOPIFY Variant"),
      };
    });

    // Check the connection now (so a wrong token shows at once), then sync.
    ctx.api.post("/sync", async (req) => {
      await ctx.docs.count("SHOPIFY Order");
      const what = String(body(req).what ?? "all");
      if (!["all", "orders", "inventory"].includes(what)) return { status: 400, body: { error: "sync all, orders or inventory" } };
      try {
        const s = await connect(ctx);
        const full = body(req).full === true;
        const started: string[] = [];
        if (what !== "inventory" && (await startSync(ctx, "orders", full))) started.push("orders");
        if (what !== "orders" && (await startSync(ctx, "inventory", full))) started.push("inventory");
        return { shop: s.shop, location: s.location, started };
      } catch (e) {
        return failure(e);
      }
    });

    const orderAction = (path: string, run: (o: Doc<"SHOPIFY Order">, req: Request) => Promise<unknown>) =>
      ctx.api.post(`/orders/:id/${path}`, async (req) => {
        const order = await record("SHOPIFY Order", req.params.id);
        if (!order) return { status: 404, body: { error: "no such order" } };
        try {
          return await run(order, req);
        } catch (e) {
          return failure(e);
        }
      });
    orderAction("fulfill", (o, req) => actions.fulfill(ctx, o, body(req)));
    orderAction("mark-paid", (o) => actions.markPaid(ctx, o));
    orderAction("close", (o) => actions.close(ctx, o));
    orderAction("open", (o) => actions.open(ctx, o));
    orderAction("cancel", (o, req) => actions.cancel(ctx, o, body(req)));
    orderAction("note", (o, req) => actions.note(ctx, o, body(req)));

    const shipmentAction = (path: string, run: (s: Doc<"SHOPIFY Shipment">, req: Request) => Promise<unknown>) =>
      ctx.api.post(`/shipments/:id/${path}`, async (req) => {
        const shipment = await record("SHOPIFY Shipment", req.params.id);
        if (!shipment) return { status: 404, body: { error: "no such shipment" } };
        try {
          return await run(shipment, req);
        } catch (e) {
          return failure(e);
        }
      });
    shipmentAction("tracking", (s, req) => actions.updateTracking(ctx, s, body(req)));
    shipmentAction("cancel", (s) => actions.cancelShipment(ctx, s));

    const variantAction = (path: string, run: (v: Doc<"SHOPIFY Variant">, req: Request) => Promise<unknown>) =>
      ctx.api.post(`/variants/:id/${path}`, async (req) => {
        const variant = await record("SHOPIFY Variant", req.params.id);
        if (!variant) return { status: 404, body: { error: "no such variant" } };
        try {
          return await run(variant, req);
        } catch (e) {
          return failure(e);
        }
      });
    variantAction("adjust", (v, req) =>
      actions.changeStock(ctx, v, { delta: actions.integer(body(req).delta, "the change") }, String(body(req).reason ?? "correction")),
    );
    variantAction("set", (v, req) => {
      const target = actions.integer(body(req).available, "available");
      if (target < 0) throw new BadRequest("available can't be negative");
      return actions.changeStock(ctx, v, { target }, "correction");
    });

    // ---- The assistant ----

    ctx.ai.tool(
      "find_orders",
      {
        description: "Find Shopify orders by order number (#1001), customer name or email, newest first, with payment, fulfilment and tracking.",
        input: { type: "object", properties: { query: { type: "string", description: "Order number, name or email" } }, required: ["query"] },
        readOnly: true,
      },
      async ({ query }: { query: string }) => {
        const q = String(query).trim();
        const found = await ctx.docs.search("SHOPIFY Order", q.replace(/^#/, ""), { limit: 5, orderBy: "ordered_at desc" });
        const out = [];
        for (const row of found) {
          // With its items (a list leaves child rows out).
          const o = (await ctx.docs.get("SHOPIFY Order", row.id)) ?? row;
          const shipments = await ctx.docs.list("SHOPIFY Shipment", { filters: { shopify_order: o.id }, limit: 5 });
          out.push({
            order: o.order_number,
            customer: o.customer_name,
            ordered: o.ordered_at,
            status: o.status,
            payment: o.financial_status,
            fulfilment: o.fulfillment_status,
            total: `${o.total} ${o.currency}`,
            items: (o.lines ?? []).map((l) => ({ item: l.title, sku: l.sku, quantity: l.quantity, to_ship: l.unfulfilled })),
            shipments: shipments.map((s) => ({ carrier: s.tracking_company, number: s.tracking_number, link: s.tracking_url, status: s.status })),
          });
        }
        return out;
      },
    );

    ctx.ai.tool(
      "stock",
      {
        description: "Stock of Shopify products by SKU, barcode or product name: available, on hand and committed at the store's location.",
        input: { type: "object", properties: { query: { type: "string", description: "SKU, barcode or product name" } }, required: ["query"] },
        readOnly: true,
      },
      async ({ query }: { query: string }) => {
        const variants = await ctx.docs.search("SHOPIFY Variant", String(query).trim(), { limit: 10 });
        return variants
          .filter((v) => v.product_status !== "DELETED")
          .map((v) => ({ product: v.title, sku: v.sku, available: v.available, on_hand: v.on_hand, committed: v.committed, low: Boolean(v.low_stock) }));
      },
    );

    ctx.ai.tool(
      "low_stock",
      { description: "Shopify variants that are low on stock, least available first.", readOnly: true },
      async () => {
        const variants = await ctx.docs.list("SHOPIFY Variant", { filters: { low_stock: true }, orderBy: "available asc", limit: 50 });
        return variants.map((v) => ({ product: v.title, sku: v.sku, available: v.available }));
      },
    );

    ctx.ui.page({ route: "store", title: "Shopify", entry: "shopify.html" });
  },
});

