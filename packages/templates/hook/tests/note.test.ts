import { describe, expect, it } from "@loom/plugin-test";

describe("notes", () => {
  it("capitalises and trims the title", async (t) => {
    const note = await t.insert({ doctype: "{{NAMESPACE}} Note", title: "  buy milk " });
    expect(note.title).toBe("Buy milk");
  });

  it("refuses an empty title", async (t) => {
    await expect(t.insert({ doctype: "{{NAMESPACE}} Note", title: "  " })).rejects.toThrow("needs a title");
  });
});
