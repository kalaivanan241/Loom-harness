import { expect, it } from "@loom/plugin-test";

it("adds its page", async (t) => {
  expect((await t.registrations()).map((r) => r.kind)).toEqual(["page"]);
});
