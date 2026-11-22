import { expect, it } from "@loom/plugin-test";

it("adds its pages, slots and field type", async (t) => {
  const kinds = (await t.registrations()).map((r) => r.kind).sort();
  expect(kinds).toEqual(["fieldtype", "page", "slot", "slot", "widget"]);
});
