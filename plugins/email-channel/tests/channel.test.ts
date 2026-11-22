import { describe, expect, it } from "@loom/plugin-test";
import { absolute, render } from "../src/render";

const KEY = "notify.channel.email";

describe("notify.channel.email", () => {
  it("emails the person the notification", async (t) => {
    await t.callService(KEY, "send", {
      to: "ann@example.com",
      title: "Stock is low",
      body: "Reorder <b>bolts</b> today.\n\nThere are 3 left.",
      link: "https://erp.example.com/app/item/BOLT",
    });
    const [sent] = await t.emails();
    expect(sent.to).toEqual(["ann@example.com"]);
    expect(sent.subject).toBe("Stock is low");
    expect(sent.text).toBe(
      "Stock is low\n\nReorder <b>bolts</b> today.\n\nThere are 3 left.\n\nOpen: https://erp.example.com/app/item/BOLT",
    );
    expect(sent.html).toContain("Reorder &lt;b&gt;bolts&lt;/b&gt; today.");
    expect(sent.html).toContain('<a href="https://erp.example.com/app/item/BOLT">Open in Loom</a>');
  });

  it("refuses someone without an email address", async (t) => {
    await expect(t.callService(KEY, "send", { to: "Administrator", title: "x", body: null, link: null })).rejects.toThrow(
      "Administrator has no email address",
    );
    expect(await t.emails()).toEqual([]);
  });
});

describe("links", () => {
  it("makes desk links absolute with the site URL, and leaves them out without it", () => {
    expect(absolute("/app/item/X", "https://erp.example.com/")).toBe("https://erp.example.com/app/item/X");
    expect(absolute("/app/item/X", undefined)).toBe(null);
    expect(absolute("/app/item/X", "http://erp.example.com")).toBe(null);
    expect(absolute("https://elsewhere.example.com/a", undefined)).toBe("https://elsewhere.example.com/a");
    expect(absolute(null, "https://erp.example.com")).toBe(null);
    expect(render("Hi", null, null)).toEqual({
      text: "Hi",
      html: '<!doctype html><html><body style="font-family: system-ui, sans-serif; line-height: 1.5; color: #1f2328"><h2 style="font-size: 18px; margin: 0 0 12px">Hi</h2></body></html>',
    });
  });
});
