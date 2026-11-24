import { describe, expect, it } from "@loom/plugin-test";
import { API, connected, gql, LOCATION, order, ordersPage, sent, SHOP, SHOP_INFO, shipped, TOKEN, variant, variantsPage } from "./helpers";

describe("connecting", () => {
  it("says what's missing before anything reaches Shopify", async (t) => {
    let res = await t.request("POST", "/sync");
    expect(res.status).toBe(409);
    expect((res.body as { error: string }).error).toContain("set your store's address");

    await t.settings({ shop_domain: "https://Acme.myshopify.com/admin" });
    res = await t.request("POST", "/sync");
    expect(res.status).toBe(409);
    expect((res.body as { error: string }).error).toContain("Admin API access token");

    await t.settings({ shop_domain: "acme.example.com" });
    res = await t.request("POST", "/sync");
    expect((res.body as { error: string }).error).toContain("isn't a myshopify.com address");
    expect(await t.httpRequests()).toEqual([]);

    const status = (await t.request("GET", "/status")).body as Record<string, unknown>;
    expect(status).toMatchObject({ store: null, connected: false, orders: 0, variants: 0 });
  });

  it("checks the connection, then syncs orders and stock in the background", async (t) => {
    await connected(t);
    await t.mockHttp(SHOP, SHOP_INFO);
    const res = await t.request("POST", "/sync");
    expect(res.status).toBe(200);
    expect(res.body).toEqual({ shop: "Acme", location: { id: LOCATION, name: "Warehouse" }, started: ["orders", "inventory"] });
    const [req] = await t.httpRequests();
    expect(req.url).toBe(API);
    expect(req.headers["x-shopify-access-token"]).toBe(TOKEN);

    // A second click while they run starts nothing new.
    expect(((await t.request("POST", "/sync")).body as { started: string[] }).started).toEqual([]);
    const status = (await t.request("GET", "/status")).body as Record<string, unknown>;
    expect(status).toMatchObject({ store: SHOP, connected: true, webhooks: true, shop: "Acme", currency: "USD", last_error: null });
  });

  it("uses the client credentials grant for a Dev Dashboard app, once per day", async (t) => {
    await t.settings({ shop_domain: "acme", client_id: "client-1" });
    await t.secrets({ client_secret: "s3cret" });
    await t.mockHttp(SHOP, [{ status: 200, body: { access_token: "shpat_from_grant", scope: "read_orders", expires_in: 86399 } }, SHOP_INFO]);
    expect((await t.request("POST", "/sync", { body: { what: "orders" } })).status).toBe(200);
    await t.mockHttp(SHOP, SHOP_INFO);
    expect((await t.request("POST", "/sync", { body: { what: "orders" } })).status).toBe(200);

    const reqs = await t.httpRequests();
    expect(reqs.map((r) => r.url)).toEqual([`https://${SHOP}/admin/oauth/access_token`, API, API]);
    expect(reqs[0].body).toBe("grant_type=client_credentials&client_id=client-1&client_secret=s3cret");
    expect(reqs[0].headers["content-type"]).toBe("application/x-www-form-urlencoded");
    expect(reqs[1].headers["x-shopify-access-token"]).toBe("shpat_from_grant");
    expect(reqs[2].headers["x-shopify-access-token"]).toBe("shpat_from_grant");
  });

  it("reports a refused token, and only to managers", async (t) => {
    await connected(t);
    await t.mockHttp(SHOP, { status: 401, body: { errors: "[API] Invalid API key or access token" } });
    const res = await t.request("POST", "/sync");
    expect(res.status).toBe(502);
    expect((res.body as { error: string }).error).toContain("Shopify refused the access token");
    expect((await t.request("POST", "/sync", { body: { what: "nope" } })).status).toBe(400);

    const clerk = t.as("clerk@example.com", ["All"]);
    expect((await clerk.request("POST", "/sync")).status).toBe(403);
    expect((await clerk.request("GET", "/status")).status).toBe(403);
    const manager = t.as("mia@example.com", ["Shopify Manager"]);
    expect((await manager.request("GET", "/status")).status).toBe(200);
  });
});

describe("syncing orders", () => {
  it("imports orders page by page, then only what changed", async (t) => {
    await connected(t, { order_days: 30 });
    await t.mockHttp(SHOP, [ordersPage([order(1001)], "c1"), ordersPage([shipped(1002)])]);
    await t.runJob("sync_orders", {});
    const since = /'(.+)'/.exec(String((await sent(t))[0].variables.query))![1];
    await t.runJob("sync_orders", { cursor: "c1", since });

    const orders = await t.list("SHOPIFY Order", {});
    expect(orders.length).toBe(2);
    const [first] = await t.list("SHOPIFY Order", { filters: { order_number: "#1001" } });
    expect(first).toMatchObject({
      customer_name: "Ann Lee",
      email: "ann@example.com",
      status: "open",
      financial_status: "PAID",
      fulfillment_status: "UNFULFILLED",
      total: "50.00",
      currency: "USD",
      items_count: 2,
      unfulfilled_count: 2,
      tags: "vip",
      ordered_at: "2026-11-21T09:30:00",
      shipping_address: "Ann Lee\n1 Main St\nSpringfield IL 62701\nUnited States",
    });
    const [found] = (await t.callTool("find_orders", { query: "#1001" })) as { items: unknown[] }[];
    expect(found.items).toEqual([{ item: "Logo tee", sku: "TEE-2", quantity: 2, to_ship: 2 }]);
    const [shipment] = await t.list("SHOPIFY Shipment", {});
    expect(shipment).toMatchObject({ order_number: "#1002", status: "SUCCESS", tracking_company: "UPS", tracking_number: "1Z999" });

    const queries = await sent(t);
    expect(queries[0].variables).toMatchObject({ cursor: null });
    expect(String(queries[0].variables.query)).toContain("updated_at:>=");
    expect(queries[1].variables.cursor).toBe("c1");

    // The next run asks only for what changed since the newest order seen.
    await t.mockHttp(SHOP, ordersPage([]));
    await t.runJob("sync_orders", {});
    expect((await sent(t))[2].variables.query).toBe("updated_at:>='2026-11-21T12:00:00Z'");
    expect(((await t.request("GET", "/status")).body as { last_orders_sync?: string }).last_orders_sync).toBeTruthy();
  });

  it("syncs the same order again without duplicating it, its lines or shipments", async (t) => {
    await connected(t);
    await t.mockHttp(SHOP, ordersPage([shipped(1003)]));
    await t.runJob("sync_orders", {});
    await t.runJob("sync_orders", {});
    expect((await t.list("SHOPIFY Order", {})).length).toBe(1);
    expect((await t.list("SHOPIFY Shipment", {})).length).toBe(1);
    const [found] = (await t.callTool("find_orders", { query: "#1003" })) as { items: unknown[] }[];
    expect(found.items.length).toBe(1);
  });

  it("records a failed sync for the Store tab and lets the job retry", async (t) => {
    await connected(t);
    await t.mockHttp(SHOP, { status: 200, body: { errors: [{ message: "Throttled", extensions: { code: "THROTTLED" } }] } });
    await expect(t.runJob("sync_orders", {})).rejects.toThrow("rate limit");
    await t.mockHttp(SHOP, { status: 200, body: { errors: [{ message: "Access denied for customer field." }] } });
    await expect(t.runJob("sync_orders", {})).rejects.toThrow("Access denied for customer field.");
    const status = (await t.request("GET", "/status")).body as { last_error: string };
    expect(status.last_error).toBe("orders: Access denied for customer field.");
  });

  it("keeps syncing on a schedule once the store is connected", async (t) => {
    await connected(t, { location_id: LOCATION });
    await t.advance("1h");
    expect(await t.httpRequests()).toEqual([]);

    // Whichever sync runs first, one answer serves both.
    const both = (orders: unknown[]) =>
      gql({
        orders: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: orders },
        productVariants: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [variant(1, 9)] },
      });
    await t.mockHttp(SHOP, [SHOP_INFO, both([order(1004)])]);
    expect((await t.request("POST", "/sync")).status).toBe(200);
    await t.advance("1m");
    expect((await t.list("SHOPIFY Order", {})).length).toBe(1);
    expect((await t.list("SHOPIFY Variant", {})).length).toBe(1);

    await t.mockHttp(SHOP, both([order(1005)]));
    await t.advance("1h");
    expect((await t.list("SHOPIFY Order", {})).length).toBe(2);
  });
});

describe("syncing stock", () => {
  it("imports every variant with its stock at the location, and flags low stock", async (t) => {
    await connected(t, { low_stock_threshold: 5 });
    await t.mockHttp(SHOP, [SHOP_INFO, variantsPage([variant(1, 9), variant(2, 3)], "v1"), variantsPage([variant(3, 0, { inventoryItem: { id: "gid://shopify/InventoryItem/3", tracked: false, inventoryLevel: null } })])]);
    await t.runJob("sync_inventory", {});
    await t.runJob("sync_inventory", { cursor: "v1" });

    const [one] = await t.list("SHOPIFY Variant", { filters: { sku: "TEE-1" } });
    expect(one).toMatchObject({ title: "Logo tee", available: 9, on_hand: 11, committed: 2, tracked: true, low_stock: false, price: "25.00", location_id: LOCATION });
    const [two] = await t.list("SHOPIFY Variant", { filters: { sku: "TEE-2" } });
    expect(two).toMatchObject({ title: "Logo tee — Size 2", available: 3, low_stock: true });
    const [three] = await t.list("SHOPIFY Variant", { filters: { sku: "TEE-3" } });
    expect(three).toMatchObject({ tracked: false, low_stock: false });
    const queries = await sent(t);
    expect(queries[1].variables).toEqual({ cursor: null, query: null, location: LOCATION });
    // Imported low: nobody is told about stock that was already low.
    expect(await t.notifications()).toEqual([]);
  });

  it("tells the Shopify Manager role when a variant runs low", async (t) => {
    await connected(t, { location_id: LOCATION, low_stock_threshold: 5 });
    // Acting as someone stores them, with their roles.
    await t.as("mia@example.com", ["Shopify Manager"]).request("GET", "/status");
    await t.mockHttp(SHOP, [variantsPage([variant(2, 8)]), variantsPage([variant(2, 4)]), variantsPage([variant(2, 2)])]);
    await t.runJob("sync_inventory", {});
    await t.runJob("sync_inventory", {});
    await t.runJob("sync_inventory", {});
    const told = (await t.notifications()).filter((n) => n.to === "mia@example.com");
    expect(told.length).toBe(1);
    expect(told[0]).toMatchObject({ title: "Low on stock: Logo tee — Size 2", body: "4 available (SKU TEE-2)." });
  });
});
