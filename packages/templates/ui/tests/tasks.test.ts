import { describe, expect, it } from "@loom/plugin-test";

describe("tasks", () => {
  it("adds a page", async (t) => {
    const kinds = (await t.registrations()).map((r) => `${r.kind} ${r.key}`).sort();
    expect(kinds).toEqual(["page tasks", "route POST /tasks", "route POST /tasks/:id/done"]);
  });

  it("adds tasks and marks them done", async (t) => {
    const added = await t.request("POST", "/tasks", { body: { title: "Write the release notes" } });
    expect(added.status).toBe(200);
    const id = (added.body as { id: string }).id;
    const done = await t.request("POST", `/tasks/${id}/done`);
    expect(done.status).toBe(200);
    expect((await t.list("{{NAMESPACE}} Task"))[0]).toMatchObject({ title: "Write the release notes", done: true });
  });

  it("needs a title", async (t) => {
    expect((await t.request("POST", "/tasks", { body: { title: " " } })).status).toBe(400);
  });
});
