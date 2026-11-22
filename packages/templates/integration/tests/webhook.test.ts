import { describe, expect, it } from "@loom/plugin-test";

// HMAC-SHA256 of BODY with the key "s3cret".
const BODY = '{"id":1}';
const SIGNATURE = "63ddab34da5838e383545e9c90b40f74a4e3daabc5dd9a8d49a51875ad4b2418";

describe("webhook", () => {
  it("records a signed delivery in the background", async (t) => {
    await t.secrets({ webhook_secret: "s3cret" });
    const res = await t.request("POST", "/webhook", {
      body: BODY,
      headers: { "content-type": "application/json", "x-signature": SIGNATURE, "x-delivery-id": "d-1" },
    });
    expect(res.status).toBe(202);
    expect(await t.advance("1m")).toBe(1);
    const events = await t.list("{{NAMESPACE}} Event");
    expect(events[0]).toMatchObject({ delivery: "d-1", payload: { id: 1 } });
  });

  it("refuses a bad signature", async (t) => {
    await t.secrets({ webhook_secret: "s3cret" });
    const res = await t.request("POST", "/webhook", { body: BODY, headers: { "x-signature": "nope" } });
    expect(res.status).toBe(401);
    expect(await t.advance("1m")).toBe(0);
  });
});
