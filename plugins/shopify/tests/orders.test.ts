import { describe, expect, it } from "@loom/plugin-test";
import { connected, gql, importOrder, LOCATION, order, sent, SHOP, shipped, userErrors } from "./helpers";

function fulfillmentOrders(...nodes: { id: string; status?: string; location?: string; can?: boolean }[]) {
  return gql({
    order: {
      fulfillmentOrders: {
        nodes: nodes.map((n) => ({
          id: n.id,
          status: n.status ?? "OPEN",
          supportedActions: n.can === false ? [{ action: "HOLD" }] : [{ action: "CREATE_FULFILLMENT" }, { action: "HOLD" }],
          assignedLocation: { location: { id: n.location ?? LOCATION } },
        })),
      },
    },
  });
}

describe("shipping orders", () => {
  it("ships everything left, with tracking, one fulfilment per location", async (t) => {
    await connected(t);
    const o = await importOrder(t, order(2001));
    await t.mockHttp(SHOP, [
      fulfillmentOrders({ id: "gid://shopify/FulfillmentOrder/1" }, { id: "gid://shopify/FulfillmentOrder/2", location: "gid://shopify/Location/2" }, { id: "gid://shopify/FulfillmentOrder/3", can: false }),
      gql({ fulfillmentCreate: { fulfillment: { id: "gid://shopify/Fulfillment/1", status: "SUCCESS" }, userErrors: [] } }),
      gql({ fulfillmentCreate: { fulfillment: { id: "gid://shopify/Fulfillment/2", status: "SUCCESS" }, userErrors: [] } }),
      gql({ order: shipped(2001) }),
    ]);
    const res = await t.request("POST", `/orders/${o.id}/fulfill`, {
      body: { tracking_company: "UPS", tracking_number: "1Z999", tracking_url: "https://ups.example/1Z999", notify_customer: true },
    });
    expect(res.status).toBe(200);
    expect(res.body).toMatchObject({ order_number: "#2001", fulfillment_status: "FULFILLED", unfulfilled_count: 0 });

    const q = await sent(t);
    expect(q[1].variables).toEqual({ id: "gid://shopify/Order/2001" });
    expect(q[2].variables).toEqual({
      fulfillment: {
        lineItemsByFulfillmentOrder: [{ fulfillmentOrderId: "gid://shopify/FulfillmentOrder/1" }],
        notifyCustomer: true,
        trackingInfo: { number: "1Z999", company: "UPS", url: "https://ups.example/1Z999" },
      },
    });
    expect((q[3].variables.fulfillment as { lineItemsByFulfillmentOrder: unknown }).lineItemsByFulfillmentOrder).toEqual([
      { fulfillmentOrderId: "gid://shopify/FulfillmentOrder/2" },
    ]);
    const [s] = await t.list("SHOPIFY Shipment", {});
    expect(s).toMatchObject({ shopify_order: o.id, tracking_number: "1Z999", tracking_company: "UPS" });
  });

  it("says when there's nothing to ship, a bad link, or what Shopify refused", async (t) => {
    await connected(t);
    const o = await importOrder(t, order(2002));
    await t.mockHttp(SHOP, fulfillmentOrders({ id: "gid://shopify/FulfillmentOrder/9", status: "CLOSED", can: false }));
    let res = await t.request("POST", `/orders/${o.id}/fulfill`, { body: {} });
    expect(res.status).toBe(409);
    expect((res.body as { error: string }).error).toBe("#2002 has nothing left to ship");

    res = await t.request("POST", `/orders/${o.id}/fulfill`, { body: { tracking_url: "javascript:alert(1)" } });
    expect(res.status).toBe(400);

    await t.mockHttp(SHOP, [fulfillmentOrders({ id: "gid://shopify/FulfillmentOrder/1" }), gql({ fulfillmentCreate: { fulfillment: null, userErrors: userErrors("trackingInfo", "Tracking number is invalid") } })]);
    res = await t.request("POST", `/orders/${o.id}/fulfill`, { body: { tracking_number: "?" } });
    expect(res.status).toBe(422);
    expect((res.body as { error: string }).error).toBe("Tracking number is invalid");
    expect((await t.request("POST", "/orders/nope/fulfill", { body: {} })).status).toBe(404);
  });

  it("updates a shipment's tracking and cancels it", async (t) => {
    await connected(t);
    await importOrder(t, shipped(2003));
    const [s] = await t.list("SHOPIFY Shipment", {});
    const moved = shipped(2003, { company: "DHL", number: "JD01", url: "https://dhl.example/JD01" });
    const mark = (await sent(t)).length;
    await t.mockHttp(SHOP, [gql({ fulfillmentTrackingInfoUpdate: { fulfillment: { id: s.shopify_id, status: "SUCCESS" }, userErrors: [] } }), gql({ order: moved })]);
    let res = await t.request("POST", `/shipments/${s.id}/tracking`, { body: { tracking_company: "DHL", tracking_number: "JD01", notify_customer: true } });
    expect(res.status).toBe(200);
    expect(res.body).toMatchObject({ tracking_company: "DHL", tracking_number: "JD01" });
    expect((await sent(t))[mark].variables).toEqual({ id: "gid://shopify/Fulfillment/2003", tracking: { number: "JD01", company: "DHL" }, notify: true });
    expect((await t.request("POST", `/shipments/${s.id}/tracking`, { body: {} })).status).toBe(400);

    await t.mockHttp(SHOP, [gql({ fulfillmentCancel: { fulfillment: { id: s.shopify_id, status: "CANCELLED" }, userErrors: [] } }), gql({ order: shipped(2003, undefined, "CANCELLED") })]);
    res = await t.request("POST", `/shipments/${s.id}/cancel`);
    expect(res.status).toBe(200);
    expect((res.body as { status: string }).status).toBe("CANCELLED");
    expect((await t.request("POST", `/shipments/${s.id}/cancel`)).status).toBe(409);
    expect((await t.request("POST", "/shipments/nope/cancel")).status).toBe(404);
  });
});

describe("order status", () => {
  it("marks paid, closes and reopens", async (t) => {
    await connected(t);
    const o = await importOrder(t, order(2004, { displayFinancialStatus: "PENDING" }));
    await t.mockHttp(SHOP, [gql({ orderMarkAsPaid: { order: { id: o.shopify_id }, userErrors: [] } }), gql({ order: order(2004) })]);
    expect(((await t.request("POST", `/orders/${o.id}/mark-paid`)).body as { financial_status: string }).financial_status).toBe("PAID");

    await t.mockHttp(SHOP, [gql({ orderClose: { order: { id: o.shopify_id }, userErrors: [] } }), gql({ order: order(2004, { closed: true }) })]);
    expect(((await t.request("POST", `/orders/${o.id}/close`)).body as { status: string }).status).toBe("closed");

    await t.mockHttp(SHOP, [gql({ orderOpen: { order: { id: o.shopify_id }, userErrors: [] } }), gql({ order: order(2004) })]);
    expect(((await t.request("POST", `/orders/${o.id}/open`)).body as { status: string }).status).toBe("open");

    await t.mockHttp(SHOP, gql({ orderMarkAsPaid: { order: null, userErrors: userErrors("id", "Order can't be marked as paid") } }));
    const res = await t.request("POST", `/orders/${o.id}/mark-paid`);
    expect(res.status).toBe(422);
  });

  it("saves the note and tags in Shopify", async (t) => {
    await connected(t);
    const o = await importOrder(t, order(2005));
    const mark = (await sent(t)).length;
    await t.mockHttp(SHOP, [gql({ orderUpdate: { order: { id: o.shopify_id }, userErrors: [] } }), gql({ order: order(2005, { note: "Gift wrap", tags: ["vip", "gift"] }) })]);
    const res = await t.request("POST", `/orders/${o.id}/note`, { body: { note: "Gift wrap", tags: "vip, gift, " } });
    expect(res.body).toMatchObject({ note: "Gift wrap", tags: "vip, gift" });
    expect((await sent(t))[mark].variables).toEqual({ input: { id: "gid://shopify/Order/2005", note: "Gift wrap", tags: ["vip", "gift"] } });
    expect((await t.request("POST", `/orders/${o.id}/note`, { body: {} })).status).toBe(400);
  });

  it("cancels in Shopify and syncs the result shortly after", async (t) => {
    await connected(t);
    const o = await importOrder(t, order(2006));
    const mark = (await sent(t)).length;
    await t.mockHttp(SHOP, gql({ orderCancel: { job: { id: "gid://shopify/Job/1", done: false }, orderCancelUserErrors: [] } }));
    const res = await t.request("POST", `/orders/${o.id}/cancel`, { body: { reason: "customer", refund: true, notify_customer: true, staff_note: "Asked by phone" } });
    expect(res.body).toEqual({ cancelling: true, order: o.id });
    expect((await sent(t))[mark].variables).toEqual({
      id: "gid://shopify/Order/2006",
      reason: "CUSTOMER",
      restock: true,
      notify: true,
      note: "Asked by phone",
      refundMethod: { originalPaymentMethodsRefund: true },
    });

    await t.mockHttp(SHOP, gql({ order: order(2006, { cancelledAt: "2026-11-22T10:00:00Z", cancelReason: "CUSTOMER" }) }));
    await t.advance("1m");
    const [after] = await t.list("SHOPIFY Order", {});
    expect(after).toMatchObject({ status: "cancelled", cancel_reason: "CUSTOMER" });
    expect((await t.request("POST", `/orders/${o.id}/cancel`, { body: {} })).status).toBe(409);
    expect((await t.request("POST", `/orders/${o.id}/fulfill`, { body: {} })).status).toBe(409);
  });

  it("refuses a bad reason, and shows Shopify's refusal", async (t) => {
    await connected(t);
    const o = await importOrder(t, order(2007));
    expect((await t.request("POST", `/orders/${o.id}/cancel`, { body: { reason: "bored" } })).status).toBe(400);
    await t.mockHttp(SHOP, gql({ orderCancel: { job: null, orderCancelUserErrors: userErrors("orderId", "Order has already been fulfilled", "INVALID") } }));
    const res = await t.request("POST", `/orders/${o.id}/cancel`, { body: {} });
    expect(res.status).toBe(422);
    expect((res.body as { error: string }).error).toBe("Order has already been fulfilled");
  });

  it("lets only Shopify Managers act, and never reaches Shopify for anyone else", async (t) => {
    await connected(t);
    const o = await importOrder(t, order(2008));
    const before = (await t.httpRequests()).length;
    const clerk = t.as("clerk@example.com", ["Sales User"]);
    for (const action of ["fulfill", "mark-paid", "close", "open", "cancel", "note"]) {
      expect((await clerk.request("POST", `/orders/${o.id}/${action}`, { body: {} })).status).toBe(403);
    }
    expect((await t.httpRequests()).length).toBe(before);

    const mia = t.as("mia@example.com", ["Shopify Manager"]);
    await t.mockHttp(SHOP, [gql({ orderClose: { order: { id: o.shopify_id }, userErrors: [] } }), gql({ order: order(2008, { closed: true }) })]);
    expect((await mia.request("POST", `/orders/${o.id}/close`)).status).toBe(200);
  });
});
