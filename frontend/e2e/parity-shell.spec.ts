// Parity with the Vue desk: the shell (login, navbar, sidebar, branding,
// keyboard) and how /app/<name> resolves. See docs/fork/FRONTEND_PARITY.md.
import { expect, test } from "@playwright/test";
import { ADMIN, login } from "./support";

test("login returns to the page that was asked for", async ({ page }) => {
  await page.goto("/app/Demo%20Invoice?sort=grand_total&order=asc");
  await expect(page).toHaveURL(/\/login\?redirect=/);
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password").fill(ADMIN.password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app\/Demo%20Invoice\?.*sort=grand_total/);
  await expect(page.getByRole("heading", { name: "Demo Invoice" })).toBeVisible();
});

test("navbar: home, search opens the palette, the account menu logs out", async ({ page }) => {
  await login(page);
  await page.goto("/app/Demo%20Customer");
  await page.getByRole("link", { name: "Home" }).click();
  await expect(page).toHaveURL(/\/app$/);

  await page.getByRole("button", { name: /Search or jump to/ }).click();
  await expect(page.getByPlaceholder("Search apps, DocTypes and tools…")).toBeVisible();
  await page.keyboard.press("Escape");

  await page.getByRole("button", { name: "Account" }).click();
  await expect(page.getByRole("menu")).toContainText("Administrator");
  await page.getByRole("menuitem", { name: "Log out" }).click();
  await expect(page).toHaveURL(/\/login/);
  await page.goto("/app");
  await expect(page).toHaveURL(/\/login/);
});

test("sidebar: follows the current app, lists its workspace, and stays collapsed", async ({ page }) => {
  await login(page);
  await page.goto("/app/Demo%20Customer");
  const sidebar = page.getByRole("complementary", { name: "App navigation" });
  // A DocType page belongs to its module's app.
  for (const item of ["Demo", "Customers", "Invoices", "Kitchen sink"]) {
    await expect(sidebar.getByRole("link", { name: item })).toBeVisible();
  }
  // Icon-only shortcuts aren't in the sidebar.
  await expect(sidebar.getByRole("link", { name: "New customer" })).toHaveCount(0);
  await sidebar.getByRole("link", { name: "Kitchen sink" }).click();
  await expect(page).toHaveURL(/\/app\/Demo%20Kitchen%20Sink$/);

  await sidebar.getByRole("button", { name: "Collapse sidebar" }).click();
  await expect(sidebar.getByText("Customers")).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("complementary", { name: "App navigation" }).getByRole("button", { name: "Expand sidebar" })).toBeVisible();
  await page.getByRole("button", { name: "Expand sidebar" }).click();
  await expect(sidebar.getByText("Customers")).toBeVisible();
});

test("an app's workspace shows its shortcut icons, which go where they say", async ({ page }) => {
  await login(page);
  await page.goto("/app/demo");
  const main = page.locator("#main");
  for (const icon of ["Customers", "Invoices", "New customer"]) {
    await expect(main.getByRole("button", { name: icon, exact: true })).toBeVisible();
  }
  // Sidebar-only items aren't icons.
  await expect(main.getByRole("button", { name: "Kitchen sink" })).toHaveCount(0);
  await main.getByRole("button", { name: "New customer" }).click();
  await expect(page).toHaveURL(/\/app\/Demo%20Customer\/new$/);
});

test("/app/<name> is an app's workspace, an app's page or a DocType's list", async ({ page }) => {
  await login(page);
  await page.goto("/app/demo");
  await expect(page.getByRole("heading", { name: "Demo" })).toBeVisible();
  await page.goto("/app/demo-hello");
  await expect(page.getByTestId("demo-page")).toHaveText("Hello from the demo page");
  await page.goto("/app/Demo%20Customer");
  await expect(page.getByRole("heading", { name: "Demo Customer" })).toBeVisible();
  await expect(page.getByRole("columnheader", { name: "Customer Name" })).toBeVisible();
});

test("site branding from /api/config/theme: name, colour, page title", async ({ page }) => {
  await login(page);
  const before = await (await page.request.get("/api/config/theme")).json();
  const theme = { ...(before.data ?? before), brand_name: "Acme Works", primary_color: "#0f766e" };
  const saved = await page.request.put("/api/config/theme", { data: theme });
  expect(saved.ok(), await saved.text()).toBeTruthy();
  try {
    await page.goto("/app");
    await expect(page.getByRole("link", { name: "Home" })).toContainText("Acme Works");
    await expect(page).toHaveTitle("Acme Works");
    expect(await page.evaluate(() => document.documentElement.style.getPropertyValue("--primary"))).toBe("#0f766e");
    // The login page wears it too.
    await page.request.post("/api/auth/logout");
    await page.goto("/login");
    await expect(page.getByText("Acme Works").first()).toBeVisible();
  } finally {
    await page.request.post("/api/auth/login", { data: { email: ADMIN.email, password: ADMIN.password } });
    await page.request.put("/api/config/theme", { data: before.data ?? before });
  }
});

test("keyboard: skip link, visible focus, and Enter opens a list row", async ({ page }) => {
  await login(page);
  const id = (await (await page.request.post("/api/resource/Demo Customer", { data: { customer_name: "Keyboard Kim" } })).json()).data.id;
  await page.goto("/app/Demo%20Customer");
  await expect(page.getByRole("row").filter({ hasText: "Keyboard Kim" })).toBeVisible();
  await page.keyboard.press("Tab");
  const skip = page.getByRole("link", { name: "Skip to content" });
  await expect(skip).toBeFocused();
  await expect(skip).toBeVisible();
  // It skips the navbar and sidebar: the next Tab lands in the page itself.
  await page.keyboard.press("Enter");
  await page.keyboard.press("Tab");
  expect(await page.evaluate(() => Boolean(document.activeElement?.closest("#main")))).toBe(true);

  // A focused control shows a ring.
  const search = page.getByRole("textbox", { name: "Search" });
  await search.focus();
  const ring = await search.evaluate((el) => getComputedStyle(el).boxShadow);
  expect(ring).not.toBe("none");

  const row = page.getByRole("row").filter({ hasText: "Keyboard Kim" });
  await row.focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(new RegExp(`/app/Demo%20Customer/${encodeURIComponent(id)}$`));
});
