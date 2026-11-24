// The Shopify plugin's page, in Chromium. The e2e site can't reach a real
// store, so this installs the built-in plugin, adds an order and a variant
// as a sync would, and checks the page shows them, filters them and turns
// a Shopify action on an unconnected store into a clear message. The
// plugin's own tests (plugins/shopify/tests) cover the store's API.
import { expect, test, type Frame, type Page } from "@playwright/test";
import { login } from "./support";

function store(page: Page): Frame {
  const frame = page.frames().find((f) => f.url().includes("/api/plugin-ui/shopify/"));
  if (!frame) throw new Error("the Shopify frame isn't there");
  return frame;
}

test.beforeAll(async ({ playwright, baseURL }) => {
  const request = await playwright.request.newContext({ baseURL });
  await request.post("/api/auth/login", { data: { email: "Administrator", password: process.env.LOOM_ADMIN_PASSWORD ?? "admin" } });
  const installed = (await (await request.get("/api/plugins")).json()) as { data: { name: string }[] };
  if (!installed.data.some((p) => p.name === "shopify")) {
    const drafted = await request.post("/api/plugins/catalog/shopify/install");
    expect(drafted.ok(), await drafted.text()).toBeTruthy();
    const { changeset } = (await drafted.json()) as { changeset: string };
    for (const step of ["test", "approve", "apply"]) {
      const res = await request.post(`/api/changeset/${changeset}/${step}`, { data: { confirm: true } });
      expect(res.ok(), `${step}: ${await res.text()}`).toBeTruthy();
    }
  }
  const order = await request.post("/api/resource/SHOPIFY Order", {
    data: {
      order_number: "#1001",
      customer_name: "Ann Lee",
      email: "ann@example.com",
      status: "open",
      financial_status: "PENDING",
      fulfillment_status: "UNFULFILLED",
      total: "50.00",
      currency: "USD",
      items_count: 2,
      unfulfilled_count: 2,
      ordered_at: "2026-11-21 09:30:00",
      shipping_address: "Ann Lee\n1 Main St\nSpringfield IL 62701",
      shopify_id: `gid://shopify/Order/${Date.now()}`,
      lines: [{ title: "Logo tee", sku: "TEE-2", quantity: 2, unfulfilled: 2, price: "25.00" }],
    },
  });
  expect(order.ok(), await order.text()).toBeTruthy();
  for (const [sku, available, low] of [["TEE-2", 2, 1], ["MUG-1", 40, 0]] as const) {
    const res = await request.post("/api/resource/SHOPIFY Variant", {
      data: {
        title: sku === "TEE-2" ? "Logo tee — Size 2" : "Mug",
        sku,
        available,
        on_hand: available + 2,
        committed: 2,
        low_stock: low,
        tracked: 1,
        product_status: "ACTIVE",
        shopify_id: `gid://shopify/ProductVariant/${sku}-${Date.now()}`,
        inventory_item_id: `gid://shopify/InventoryItem/${sku}`,
      },
    });
    expect(res.ok(), await res.text()).toBeTruthy();
  }
  await request.dispose();
});

test("orders to ship, stock and the store's connection", async ({ page }) => {
  await login(page);
  await page.goto("/app/p/shopify/store");
  await expect.poll(() => page.frames().some((f) => f.url().includes("/api/plugin-ui/shopify/"))).toBe(true);
  const frame = store(page);

  // Orders: the one to ship, its details and actions.
  const list = frame.getByRole("list", { name: "Orders" });
  await expect(list.getByRole("button", { name: /#1001/ })).toBeVisible();
  await list.getByRole("button", { name: /#1001/ }).click();
  await expect(frame.getByRole("heading", { name: "#1001" })).toBeVisible();
  await expect(frame.getByText("Ann Lee · ann@example.com")).toBeVisible();
  await expect(frame.getByRole("cell", { name: "Logo tee" })).toBeVisible();
  await expect(frame.getByRole("button", { name: "Mark as paid" })).toBeVisible();
  await frame.getByRole("button", { name: "Ship…" }).click();
  await frame.getByLabel("Carrier").fill("UPS");
  await frame.getByLabel("Tracking number").fill("1Z999");
  await frame.getByRole("button", { name: "Ship 2 items" }).click();
  // Not connected yet: the desk says what to do, and nothing changed.
  await expect(page.getByText(/set your store's address/)).toBeVisible();

  await frame.getByLabel("Show").selectOption("cancelled");
  await expect(frame.getByText("No orders here.")).toBeVisible();
  await frame.getByLabel("Show").selectOption("all");
  await frame.getByLabel("Search orders").fill("ann@");
  await expect(list.getByRole("button", { name: /#1001/ })).toBeVisible();

  // Inventory: low stock is marked and can be shown alone.
  await frame.getByRole("tab", { name: "Inventory" }).click();
  const tee = frame.getByRole("row", { name: /TEE-2/ });
  await expect(tee).toContainText("Low");
  await expect(frame.getByRole("row", { name: /MUG-1/ })).toBeVisible();
  await frame.getByLabel("Low on stock only").check();
  await expect(frame.getByRole("row", { name: /MUG-1/ })).toHaveCount(0);
  await tee.getByRole("button", { name: "Change…" }).click();
  await frame.getByLabel("Amount").fill("5");
  await frame.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText(/set your store's address/).first()).toBeVisible();

  // Store: not set up, with what to do.
  await frame.getByRole("tab", { name: "Store" }).click();
  await expect(frame.getByText("Not set", { exact: true })).toBeVisible();
  await expect(frame.getByText(/To connect, a System Manager sets the store's address/)).toBeVisible();
  await expect(frame.getByRole("button", { name: "Sync now" })).toBeDisabled();
});

test("the status route reports a store that isn't connected", async ({ browser }) => {
  const admin = await browser.newPage();
  await login(admin);
  const status = await admin.request.get("/api/p/shopify/status");
  expect(status.ok()).toBeTruthy();
  expect(await status.json()).toMatchObject({ store: null, connected: false, webhook_path: "/api/public/shopify/webhooks" });
  await admin.close();
});
