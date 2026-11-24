import { describe, expect, it } from "@loom/plugin-test";
import { base64, CLIENT_SECRET, connected, deliver, gql, LOCATION, order, sent, SHOP, shipped, variant, variantsPage } from "./helpers";

describe("webhooks", () => {
  it("refuses a missing or wrong signature", async (t) => {
    await connected(t);
    expect((await deliver(t, "orders/updated", { id: 1 }, { signature: "bm9wZQ==" })).status).toBe(401);
    const unsigned = await t.request("POST", "/webhooks", { body: "{}", headers: { "x-shopify-topic": "orders/updated" } });
    expect(unsigned.status).toBe(401);
    // Signed, then altered.
    const signature = base64(await t.hmacSha256(CLIENT_SECRET, JSON.stringify({ id: 1 })));
    expect((await deliver(t, "orders/updated", { id: 1 }, { signature })).status).toBe(200);
    expect((await deliver(t, "orders/updated", { id: 2 }, { signature })).status).toBe(401);
  });

  it("syncs an order once per delivery, however often Shopify sends it", async (t) => {
    await connected(t);
    const payload = { id: 1005, admin_graphql_api_id: "gid://shopify/Order/1005", name: "#1005" };
    expect((await deliver(t, "orders/create", payload, { id: "d-1" })).status).toBe(200);
    expect((await deliver(t, "orders/create", payload, { id: "d-1" })).body).toBe("already had it");
    // Another change before the first sync ran is the same job.
    expect((await deliver(t, "orders/updated", payload, { id: "d-2" })).status).toBe(200);

    await t.mockHttp(SHOP, gql({ order: order(1005) }));
    await t.advance("1m");
    const [o] = await t.list("SHOPIFY Order", {});
    expect(o).toMatchObject({ order_number: "#1005", status: "open" });
    const queries = await sent(t);
    expect(queries.length).toBe(1);
    expect(queries[0].variables).toEqual({ id: "gid://shopify/Order/1005" });
  });

  it("syncs the order a fulfilment belongs to", async (t) => {
    await connected(t);
    await deliver(t, "fulfillments/create", { id: 77, order_id: 1006 });
    await t.mockHttp(SHOP, gql({ order: shipped(1006) }));
    await t.advance("1m");
    const [s] = await t.list("SHOPIFY Shipment", {});
    expect(s).toMatchObject({ order_number: "#1006", tracking_number: "1Z999", status: "SUCCESS" });
  });

  it("keeps a deleted order, marked deleted", async (t) => {
    await connected(t);
    await t.mockHttp(SHOP, [gql({ order: order(1007) }), gql({ order: null })]);
    await t.runJob("order", { id: "gid://shopify/Order/1007" });
    await deliver(t, "orders/delete", { id: 1007 });
    await t.advance("1m");
    const [o] = await t.list("SHOPIFY Order", {});
    expect(o.status).toBe("deleted");
  });

  it("refreshes a product's variants, marking removed ones deleted", async (t) => {
    await connected(t, { location_id: LOCATION });
    await t.mockHttp(SHOP, [variantsPage([variant(1, 9), variant(2, 9)]), variantsPage([variant(2, 7)])]);
    await t.runJob("product", { id: "gid://shopify/Product/10" });
    await deliver(t, "products/update", { id: 10, admin_graphql_api_id: "gid://shopify/Product/10" });
    await t.advance("1m");
    const [one] = await t.list("SHOPIFY Variant", { filters: { sku: "TEE-1" } });
    const [two] = await t.list("SHOPIFY Variant", { filters: { sku: "TEE-2" } });
    expect(one.product_status).toBe("DELETED");
    expect(two).toMatchObject({ product_status: "ACTIVE", available: 7 });
  });

  it("refreshes stock when an inventory level changes", async (t) => {
    await connected(t, { location_id: LOCATION });
    await t.mockHttp(SHOP, [variantsPage([variant(2, 9)]), gql({ productVariant: variant(2, 1) })]);
    await t.runJob("sync_inventory", {});
    await deliver(t, "inventory_levels/update", { inventory_item_id: 2, location_id: 1, available: 1 });
    await t.advance("1m");
    const [v] = await t.list("SHOPIFY Variant", {});
    expect(v).toMatchObject({ available: 1, low_stock: true });
  });

  it("ignores other stores' and other topics' deliveries", async (t) => {
    await connected(t);
    expect((await deliver(t, "orders/create", { id: 1 }, { shop: "other.myshopify.com" })).body).toBe("not this store");
    expect((await deliver(t, "customers/update", { id: 1 })).status).toBe(200);
    await t.advance("1m");
    expect(await t.httpRequests()).toEqual([]);
  });
});
