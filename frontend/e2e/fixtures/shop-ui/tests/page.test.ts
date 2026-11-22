import { expect, it } from "@loom/plugin-test";

it("adds its pages, route, slots and field type", async (t) => {
  const kinds = (await t.registrations()).map((r) => r.kind).sort();
  expect(kinds).toEqual(["fieldtype", "page", "route", "slot", "slot", "widget"]);
});

it("adds items through its route", async (t) => {
  const res = await t.request("POST", "/items", { body: { title: "Bolt" } });
  expect(res.status).toBe(200);
  expect((await t.list("SHOPUI Item"))[0]).toMatchObject({ title: "Bolt" });
  expect((await t.request("POST", "/items", { body: {} })).status).toBe(400);
});
