// Installing plugins from the desk, in Chromium: the first-party plugins
// built into Loom are listed under Available. Install drafts a changeset,
// which is tested, approved and applied, and the plugin's page then takes
// its settings and its API key. An uploaded package is described the same
// way before anything is installed.
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "@playwright/test";
import { login } from "./support";

const repo = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

test("a System Manager installs OpenRouter from the catalog and sets it up", async ({ page }) => {
  test.setTimeout(120_000);
  await login(page);
  // From the account menu, where System Managers find Plugins.
  await page.getByRole("button", { name: "Account" }).click();
  await page.getByRole("menuitem", { name: "Plugins" }).click();
  await expect(page).toHaveURL(/\/app\/plugins$/);
  await page.getByRole("tab", { name: "Available" }).click();
  const card = page.getByTestId("catalog-openrouter");
  await expect(card).toContainText("OpenRouter");
  await card.getByRole("button", { name: "Install" }).click();

  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Install OpenRouter 1.0.0?" })).toBeVisible();
  await expect(dialog.getByText("http:openrouter.ai")).toBeVisible();
  await expect(dialog.getByText("secret:api_key")).toBeVisible();
  await dialog.getByRole("button", { name: "Draft changeset" }).click();

  await expect(page).toHaveURL(/\/app\/Changeset\//);
  await page.getByRole("button", { name: "Run tests" }).click();
  await expect(page.getByRole("button", { name: "Approve" })).toBeEnabled({ timeout: 60_000 });
  await page.getByRole("button", { name: "Approve" }).click();
  await page.getByRole("button", { name: "Apply" }).click();
  await expect(page.getByText("Applied", { exact: true }).first()).toBeVisible({ timeout: 30_000 });

  // Listed as installed, and opened from there.
  await page.goto("/app/plugins");
  await page.getByRole("tab", { name: "Available" }).click();
  await expect(card).toContainText("Installed 1.0.0");
  await card.getByRole("link", { name: "Open" }).click();
  await expect(page).toHaveURL(/\/app\/plugins\/openrouter$/);

  await page.getByLabel("Model").fill("anthropic/claude-opus-5.5");
  await page.getByRole("button", { name: "Save settings" }).click();
  await expect(page.getByText("OpenRouter's settings are saved")).toBeVisible();

  await expect(page.getByTestId("secret-api_key-state")).toHaveText("Not set");
  await page.getByLabel("api_key").fill("sk-or-e2e");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByTestId("secret-api_key-state")).toHaveText("Set");

  const detail = (await (await page.request.get("/api/plugins/openrouter")).json()) as {
    settings: Record<string, unknown>;
    secrets: { name: string; set: boolean }[];
  };
  expect(detail.settings).toEqual({ model: "anthropic/claude-opus-5.5" });
  expect(detail.secrets).toEqual([{ name: "api_key", set: true }]);
  expect(JSON.stringify(detail)).not.toContain("sk-or-e2e");

  // The form keeps the saved model after a reload; the key stays write-only.
  await page.reload();
  await expect(page.getByLabel("Model")).toHaveValue("anthropic/claude-opus-5.5");
  await expect(page.getByLabel("api_key")).toHaveValue("");
});

test("an uploaded package is described before it's installed", async ({ page }) => {
  await login(page);
  await page.goto("/app/plugins");
  await page.getByLabel("Plugin package").setInputFiles(resolve(repo, "crates/loom_plugin/catalog/deepinfra.loomplugin"));
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Install DeepInfra 1.0.0?" })).toBeVisible();
  await expect(dialog.getByText("http:api.deepinfra.com")).toBeVisible();
  await expect(dialog.getByText(/Not signed/)).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
});
