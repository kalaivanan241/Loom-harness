// Creating records from the desk, whatever their naming rule.
import { expect, test } from "@playwright/test";
import { login, unique } from "./support";

test("a user created in the desk is named by their email and can sign in", async ({ page, browser }) => {
  await login(page);
  const email = `${unique("desk").replace(/\s+/g, "-").toLowerCase()}@naming.test`;
  await page.goto("/app/User/new");
  await page.getByRole("textbox", { name: /^Email/ }).fill(email);
  await page.getByLabel("Full Name").fill("Desk Made");
  await page.getByLabel("New Password").fill("desk-pass-1");
  await page.getByLabel("Roles").fill('["All"]');
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText("User created")).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/app/User/${encodeURIComponent(email).replace(/\./g, "\\.")}$`));

  const them = await browser.newPage();
  await login(them, email, "desk-pass-1");
  await expect(them).toHaveURL(/\/app/);
  await them.close();
});

test("a role created in the desk is named by its role name", async ({ page }) => {
  await login(page);
  const role = unique("Desk Role");
  await page.goto("/app/Role/new");
  await page.getByLabel("Role Name").fill(role);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText("Role created")).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/app/Role/${encodeURIComponent(role)}$`));
});

test("a DocType named by its creator asks for the name", async ({ page }) => {
  await login(page);
  await page.goto("/app/Demo%20Tag/new");
  const name = page.getByLabel("Demo Tag name");
  await expect(name).toBeVisible();
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText("Demo Tag name is required")).toBeVisible();
  await expect(page).toHaveURL(/\/new$/);

  const tag = unique("Urgent");
  await name.fill(tag);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText("Demo Tag created")).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/app/Demo%20Tag/${encodeURIComponent(tag)}$`));
  // Once created, it isn't asked for again.
  await expect(page.getByLabel("Demo Tag name")).toHaveCount(0);
});
