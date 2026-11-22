// Plugin Studio's workbench in the desk, in Chromium: a session's sandbox,
// the editor, building, loading, the inspector and simulators, the tests,
// and a proposal whose dry run shows on its changeset.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test, type Page } from "@playwright/test";

const here = dirname(fileURLToPath(import.meta.url));
const FIXTURE = resolve(here, "fixtures/studio-overdue");
const ADMIN = { email: "Administrator", password: process.env.LOOM_ADMIN_PASSWORD ?? "admin" };

/** The fixture plugin's files, path → content. */
export function fixtureFiles(dir = FIXTURE): Record<string, string> {
  const out: Record<string, string> = {};
  const walk = (d: string) => {
    for (const name of readdirSync(d)) {
      const p = join(d, name);
      if (statSync(p).isDirectory()) walk(p);
      else out[relative(dir, p)] = readFileSync(p, "utf8");
    }
  };
  walk(dir);
  return out;
}

async function login(page: Page) {
  await page.goto("/login");
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password").fill(ADMIN.password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app/);
}

/** Pick `option` in the Radix select labelled `label`. */
async function choose(page: Page, label: string, option: string | RegExp) {
  await page.getByRole("combobox", { name: label }).click();
  await page.getByRole("option", { name: option }).click();
}

test("a plugin is built, tried and proposed in the workbench", async ({ page }) => {
  test.setTimeout(150_000);
  await login(page);

  await page.goto("/app/plugins");
  await page.getByRole("link", { name: "Plugin Studio" }).click();
  await page.getByRole("button", { name: "New session" }).click();
  await page.getByLabel("Title").fill("Overdue reminders (workbench)");
  await page.getByRole("button", { name: "Open session" }).click();
  await expect(page).toHaveURL(/\/app\/studio\/[0-9a-f]+$/, { timeout: 30_000 });
  const session = page.url().split("/").pop()!;

  // The workspace, written as the builder would.
  for (const [path, content] of Object.entries(fixtureFiles())) {
    const res = await page.request.put(`/api/studio/${session}/files/${path}`, { data: { content } });
    expect(res.ok(), `${path}: ${await res.text()}`).toBeTruthy();
  }
  await page.reload();
  const files = page.getByRole("navigation", { name: "Files" });
  await expect(files.getByRole("button", { name: "src/server.ts" })).toBeVisible();
  await files.getByRole("button", { name: "src/server.ts" }).click();
  // Monaco, with the plugin's source.
  await expect(page.getByTestId("code-editor").locator(".view-lines")).toContainText("definePlugin", { timeout: 30_000 });

  // A wrong DocType name shows in Problems (with what follows from it), at its line.
  const broken = fixtureFiles()["src/server.ts"]!.replace('ctx.docs.list("Demo Invoice"', 'ctx.docs.list("Demo Invoices"');
  await page.request.put(`/api/studio/${session}/files/src/server.ts`, { data: { content: broken } });
  await page.reload();
  await page.getByRole("button", { name: "Build" }).click();
  await expect(page.getByText(/^\d+ errors?$/)).toBeVisible({ timeout: 60_000 });
  await expect(page.getByTestId("problems")).toContainText('"Demo Invoices"');
  await expect(page.getByTestId("problems")).toContainText("src/server.ts:");

  // Fixed, it builds and loads, and the inspector shows its schedule.
  await page.request.put(`/api/studio/${session}/files/src/server.ts`, { data: { content: fixtureFiles()["src/server.ts"] } });
  await page.getByRole("button", { name: "Build" }).click();
  await expect(page.getByText("built", { exact: true })).toBeVisible({ timeout: 60_000 });
  await page.getByRole("button", { name: "Load" }).click();
  await page.getByRole("tab", { name: "Inspector" }).click();
  await page.getByRole("tab", { name: "Registrations" }).click();
  await expect(page.getByTestId("registrations")).toContainText("remind");

  // The clock moves on: the schedule runs in the sandbox.
  await page.getByRole("tab", { name: "Simulate" }).click();
  await choose(page, "What happens", "Move the clock on");
  await page.getByLabel("How long").fill("5m");
  await page.getByRole("button", { name: "Run", exact: true }).click();
  await expect(page.getByTestId("simulation-result")).toContainText("jobs_ran");

  // Code run as the plugin can't read what the plugin didn't ask for.
  await choose(page, "What happens", "Run code as the plugin");
  await page.getByLabel("Code", { exact: true }).fill('return await ctx.docs.list("Demo Invoice Item");');
  await page.getByRole("button", { name: "Run", exact: true }).click();
  const result = page.getByTestId("simulation-result");
  await expect(result).toContainText("PermissionDenied");
  await expect(result).toContainText("needs doc:read:Demo Invoice Item");

  // The tests, then the proposal with its week's dry run.
  await page.getByRole("button", { name: "Run tests" }).click();
  await expect(page.getByText(/All 1 tests passed/)).toBeVisible({ timeout: 60_000 });
  await page.getByRole("button", { name: "Propose" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText("Proposed: Install Overdue reminders 0.1.0").or(page.getByTestId("propose-error"))).toBeVisible({
    timeout: 90_000,
  });
  await expect(page.getByTestId("propose-error")).toHaveCount(0);
  // It checks every minute, so the dry run's budget ends it early, and says so.
  await expect(dialog.getByTestId("dry-run")).toContainText("the clock ran for");
  await expect(dialog.getByTestId("dry-run-stopped")).toContainText(/Stopped early: it covered .+ of the 7 days \(\d+%\)/);
  await expect(dialog.getByTestId("dry-run-stopped")).toContainText("the dry run's 15 s ran out");
  await dialog.getByRole("link", { name: "Review changeset" }).click();
  await expect(page).toHaveURL(/\/app\/Changeset\//);
  const proposal = page.getByTestId("studio-proposal");
  await expect(proposal).toContainText("Proven in Plugin Studio: overdue-reminders 0.1.0");
  await expect(proposal.getByTestId("test-report")).toContainText("schedule remind");

  // Leave room for the other sessions: a site has three.
  const closed = await page.request.delete(`/api/studio/${session}`);
  expect(closed.ok()).toBeTruthy();
});
