import { describe, expect, it, type TestContext } from "@loom/plugin-test";
import { connected, gql, LOCATION, sent, SHOP, shipped, userErrors, variant, variantsPage } from "./helpers";

function level(available: number | null, tracked = true) {
  return gql({
    inventoryItem: {
      id: "gid://shopify/InventoryItem/2",
      tracked,
      inventoryLevel: available === null ? null : { quantities: [{ name: "available", quantity: available }] },
    },
  });
}
const adjusted = gql({ inventoryAdjustQuantities: { inventoryAdjustmentGroup: { changes: [] }, userErrors: [] } });

async function stocked(t: TestContext, available = 10) {
  await connected(t, { location_id: LOCATION });
  await t.mockHttp(SHOP, variantsPage([variant(2, available)]));
  await t.runJob("sync_inventory", {});
  const [v] = await t.list("SHOPIFY Variant", {});
  return v;
}

describe("stock", () => {
  it("adjusts what's available from Shopify's current quantity", async (t) => {
    const v = await stocked(t);
    await t.mockHttp(SHOP, [level(8), adjusted, gql({ productVariant: variant(2, 13) })]);
    const res = await t.request("POST", `/variants/${v.id}/adjust`, { body: { delta: 5, reason: "received" } });
    expect(res.status).toBe(200);
    expect(res.body).toMatchObject({ available: 13 });

    const q = await sent(t);
    expect(q[1].variables).toEqual({ item: "gid://shopify/InventoryItem/2", location: LOCATION });
    expect(q[2].query).toContain("@idempotent(key: $key)");
    expect(q[2].variables.input).toEqual({
      reason: "received",
      name: "available",
      changes: [{ delta: 5, inventoryItemId: "gid://shopify/InventoryItem/2", locationId: LOCATION, changeFromQuantity: 8 }],
    });
    expect(String(q[2].variables.key).length).toBe(32);
  });

  it("sets what's available, as a change from the live quantity", async (t) => {
    const v = await stocked(t);
    await t.mockHttp(SHOP, [level(7), adjusted, gql({ productVariant: variant(2, 20) })]);
    await t.request("POST", `/variants/${v.id}/set`, { body: { available: 20 } });
    const q = await sent(t);
    expect((q[2].variables.input as { reason: string; changes: { delta: number }[] }).changes[0].delta).toBe(13);
    expect((q[2].variables.input as { reason: string }).reason).toBe("correction");

    // Already there: nothing to change, only a refresh.
    await t.mockHttp(SHOP, [level(20), gql({ productVariant: variant(2, 20) })]);
    expect((await t.request("POST", `/variants/${v.id}/set`, { body: { available: 20 } })).status).toBe(200);
    expect((await sent(t)).length).toBe(q.length + 2);
  });

  it("tries once more when a sale changed the quantity meanwhile", async (t) => {
    const v = await stocked(t);
    const stale = gql({ inventoryAdjustQuantities: { inventoryAdjustmentGroup: null, userErrors: userErrors("changeFromQuantity", "The quantity changed", "CHANGE_FROM_QUANTITY_STALE") } });
    await t.mockHttp(SHOP, [level(8), stale, level(7), adjusted, gql({ productVariant: variant(2, 12) })]);
    const res = await t.request("POST", `/variants/${v.id}/adjust`, { body: { delta: 5, reason: "received" } });
    expect(res.status).toBe(200);
    const q = await sent(t);
    expect((q[4].variables.input as { changes: { changeFromQuantity: number }[] }).changes[0].changeFromQuantity).toBe(7);
  });

  it("refuses bad input, untracked items and other locations", async (t) => {
    const v = await stocked(t);
    expect((await t.request("POST", `/variants/${v.id}/adjust`, { body: { delta: 1.5 } })).status).toBe(400);
    expect((await t.request("POST", `/variants/${v.id}/adjust`, { body: { delta: 1, reason: "theft" } })).status).toBe(400);
    expect((await t.request("POST", `/variants/${v.id}/set`, { body: { available: -1 } })).status).toBe(400);
    expect((await t.request("POST", "/variants/nope/set", { body: { available: 1 } })).status).toBe(404);

    await t.mockHttp(SHOP, level(3, false));
    let res = await t.request("POST", `/variants/${v.id}/adjust`, { body: { delta: 1 } });
    expect(res.status).toBe(409);
    expect((res.body as { error: string }).error).toContain("Track quantity");
    await t.mockHttp(SHOP, level(null));
    res = await t.request("POST", `/variants/${v.id}/adjust`, { body: { delta: 1 } });
    expect((res.body as { error: string }).error).toContain("isn't stocked at the location");

    const clerk = t.as("clerk@example.com", ["Sales User"]);
    expect((await clerk.request("POST", `/variants/${v.id}/adjust`, { body: { delta: 1 } })).status).toBe(403);
  });
});

describe("the assistant's tools", () => {
  it("finds orders, stock and what's low", async (t) => {
    await connected(t, { location_id: LOCATION, low_stock_threshold: 5 });
    await t.mockHttp(SHOP, variantsPage([variant(1, 9), variant(2, 2)]));
    await t.runJob("sync_inventory", {});
    await t.mockHttp(SHOP, gql({ order: shipped(3001) }));
    await t.runJob("order", { id: "gid://shopify/Order/3001" });

    const orders = (await t.callTool("find_orders", { query: "#3001" })) as Record<string, unknown>[];
    expect(orders[0]).toMatchObject({ order: "#3001", customer: "Ann Lee", payment: "PAID", fulfilment: "FULFILLED", total: "50.00 USD" });
    expect(orders[0].shipments).toEqual([{ carrier: "UPS", number: "1Z999", link: "https://ups.example/1Z999", status: "SUCCESS" }]);

    expect(await t.callTool("stock", { query: "TEE-2" })).toEqual([{ product: "Logo tee — Size 2", sku: "TEE-2", available: 2, on_hand: 4, committed: 2, low: true }]);
    expect(await t.callTool("low_stock", {})).toEqual([{ product: "Logo tee — Size 2", sku: "TEE-2", available: 2 }]);
  });
});
