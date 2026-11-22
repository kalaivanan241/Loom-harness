import { expect, it } from "@loom/plugin-test";

it("adds a page and a widget", async (t) => {
  const kinds = (await t.registrations()).map((r) => r.kind).sort();
  expect(kinds).toEqual(["page", "widget"]);
});
