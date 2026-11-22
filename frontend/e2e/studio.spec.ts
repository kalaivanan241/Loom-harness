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

/** The fixture as a plugin of this spec's own: studio-agent.spec.ts installs
 * overdue-reminders on the same server. */
function workbenchFiles(): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [path, content] of Object.entries(fixtureFiles())) {
    out[path] = content
      .replaceAll('"overdue-reminders"', '"overdue-workbench"')
      .replaceAll('"namespace": "overdue"', '"namespace": "overduewb"')
      .replaceAll("OVERDUE Reminder", "OVERDUEWB Reminder");
  }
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
  test.setTimeout(180_000);
  // Monaco and its workers load only on the workbench.
  const requested: string[] = [];
  page.on("request", (r) => requested.push(r.url()));
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  const monaco = (urls: string[]) => urls.filter((u) => /code-editor|editor\.api|ts\.worker|editor\.worker/.test(u));
  await login(page);

  await page.goto("/app");
  await page.goto("/app/plugins");
  await expect(page.getByRole("link", { name: "Plugin Studio" })).toBeVisible();
  expect(monaco(requested), "the desk loaded Monaco before the workbench").toEqual([]);
  await page.getByRole("link", { name: "Plugin Studio" }).click();
  await page.getByRole("button", { name: "New session" }).click();
  await page.getByLabel("Title").fill("Overdue reminders (workbench)");
  await page.getByRole("button", { name: "Open session" }).click();
  await expect(page).toHaveURL(/\/app\/studio\/[0-9a-f]+$/, { timeout: 30_000 });
  const session = page.url().split("/").pop()!;

  // The workspace, written as the builder would.
  for (const [path, content] of Object.entries(workbenchFiles())) {
    const res = await page.request.put(`/api/studio/${session}/files/${path}`, { data: { content } });
    expect(res.ok(), `${path}: ${await res.text()}`).toBeTruthy();
  }
  await page.reload();
  const files = page.getByRole("navigation", { name: "Files" });
  await expect(files.getByRole("button", { name: "src/server.ts" })).toBeVisible();
  await files.getByRole("button", { name: "src/server.ts" }).click();
  // Monaco, with the plugin's source, loaded now.
  const editor = page.getByTestId("code-editor");
  await expect(editor.locator(".view-lines")).toContainText("definePlugin", { timeout: 30_000 });
  expect(monaco(requested).some((u) => u.includes("editor.api"))).toBeTruthy();

  // Edited in Monaco and saved with Ctrl+S.
  await editor.locator(".view-lines").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("\n// edited in Monaco\n");
  await expect(page.getByText("(unsaved)")).toBeVisible();
  await page.keyboard.press("Control+s");
  await expect(page.getByText("(unsaved)")).toHaveCount(0);
  const saved = await (await page.request.get(`/api/studio/${session}/files/src/server.ts`)).json();
  expect(saved.content).toContain("// edited in Monaco");

  // A type hover: its markdown is sanitised by DOMPurify (3.5, through the
  // npm override), and nothing throws.
  // Monaco's "show hover" (Ctrl+K Ctrl+I) on the word, once the TypeScript
  // worker answers. Ctrl+K in the editor is Monaco's, not the desk's
  // command palette.
  const hover = page.locator(".monaco-hover:not(.hidden)").filter({ hasText: "definePlugin" });
  await expect(async () => {
    // Line 1 is `import { definePlugin } …`: put the cursor in the word.
    await editor.locator(".view-lines").click();
    await page.keyboard.press("Control+Home");
    for (let i = 0; i < 10; i++) await page.keyboard.press("ArrowRight");
    expect(await page.evaluate(() => Boolean(document.activeElement?.closest(".monaco-editor")))).toBe(true);
    await page.keyboard.press("Control+k");
    await page.keyboard.press("Control+i");
    await expect(hover.first()).toBeVisible({ timeout: 3_000 });
  }).toPass({ timeout: 60_000 });
  await expect(page.getByPlaceholder("Search apps, DocTypes and tools…")).toHaveCount(0);
  expect(errors).toEqual([]);

  // A wrong DocType name shows in Problems (with what follows from it), at its line.
  const broken = workbenchFiles()["src/server.ts"]!.replace('ctx.docs.list("Demo Invoice"', 'ctx.docs.list("Demo Invoices"');
  await page.request.put(`/api/studio/${session}/files/src/server.ts`, { data: { content: broken } });
  await page.reload();
  await page.getByRole("button", { name: "Build" }).click();
  await expect(page.getByText(/^\d+ errors?$/)).toBeVisible({ timeout: 60_000 });
  await expect(page.getByTestId("problems")).toContainText('"Demo Invoices"');
  await expect(page.getByTestId("problems")).toContainText("src/server.ts:");

  // Fixed, it builds and loads, and the inspector shows its schedule.
  await page.request.put(`/api/studio/${session}/files/src/server.ts`, { data: { content: workbenchFiles()["src/server.ts"] } });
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
  await expect(proposal).toContainText("Proven in Plugin Studio: overdue-workbench 0.1.0");
  await expect(proposal.getByTestId("test-report")).toContainText("schedule remind");

  // Leave room for the other sessions: a site has three.
  const closed = await page.request.delete(`/api/studio/${session}`);
  expect(closed.ok()).toBeTruthy();
});
