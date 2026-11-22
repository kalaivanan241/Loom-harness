// Plugins in the desk, in Chromium.
//
// P2 acceptance test 4: a plugin's page renders with the site's theme,
// reads data through the bridge within its permissions, and is refused
// other data; its CSP lets its own scripts run in the null-origin frame
// and blocks everything else. A page that leaves the plugin's files gets
// its plugin disabled. Trusted slots and field types run only while their
// plugin is trusted and enabled, and leave nothing mounted behind.
//
// Needs DATABASE_URL (the site's database) so the fixture plugins can be
// installed with `loom plugin install`; LOOM_BIN overrides the binary.
import { execFileSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test, type APIRequestContext, type Frame, type Page } from "@playwright/test";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../..");
const bin = process.env.LOOM_BIN ?? resolve(repo, "target/debug/loom_cli");
const ADMIN = { email: "Administrator", password: process.env.LOOM_ADMIN_PASSWORD ?? "admin" };

test.skip(!process.env.DATABASE_URL, "needs DATABASE_URL to install the fixture plugins");

async function login(page: Page) {
  await page.goto("/login");
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password").fill(ADMIN.password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app/);
}

/** Pack a plugin (a fixture by default) and install it with a changeset, once. */
async function install(request: APIRequestContext, plugin: string, dir = resolve(here, "fixtures", plugin), version = "1.0.0") {
  const plugins = (await (await request.get("/api/plugins")).json()) as { data: { name: string }[] };
  if (plugins.data.some((p) => p.name === plugin)) return;
  execFileSync(bin, ["plugin", "pack", "--dir", dir], { stdio: "pipe" });
  const out = execFileSync(bin, ["plugin", "install", resolve(dir, `${plugin}-${version}.loomplugin`)], { encoding: "utf8" });
  const name = out.match(/Drafted changeset (\S+):/)?.[1];
  expect(name, out).toBeTruthy();
  for (const step of ["test", "approve", "apply"]) {
    const res = await request.post(`/api/changeset/${name}/${step}`, { data: { confirm: true } });
    expect(res.ok(), `${step}: ${await res.text()}`).toBeTruthy();
  }
}

function pluginFrame(page: Page, namespace = "shopui"): Frame {
  const frame = page.frames().find((f) => f.url().includes(`/api/plugin-ui/${namespace}/`));
  if (!frame) throw new Error("the plugin's frame isn't there");
  return frame;
}

const background = (where: Page | Frame) => where.evaluate(() => getComputedStyle(document.body).backgroundColor);

/** How many of shop-ui's desk modules are mounted now. */
const live = (page: Page) => page.evaluate(() => (window as { __shopui?: number }).__shopui ?? 0);

test.beforeAll(async ({ playwright, baseURL }) => {
  const request = await playwright.request.newContext({ baseURL });
  await request.post("/api/auth/login", { data: ADMIN });
  for (const plugin of ["shop-ui", "nav-probe"]) await install(request, plugin);
  // Every process syncs on NOTIFY; wait until this one runs them.
  await expect
    .poll(async () => ((await (await request.get("/api/plugins/ui")).json()) as { data: unknown[] }).data.length)
    .toBeGreaterThanOrEqual(3);
  await request.dispose();
});

test("a plugin page reads its data through the desk, in the desk's theme, and nothing else", async ({ page }) => {
  await login(page);
  await page.goto("/app/p/shopui/items");
  const frame = page.frameLocator('iframe[title="Items"]');
  await expect(frame.getByText("Signed in as Administrator")).toBeVisible();
  expect(await page.locator('iframe[title="Items"]').getAttribute("sandbox")).toBe("allow-scripts");

  // It reads its data through the bridge and changes it through its route.
  const title = `Bolt ${Date.now()}`;
  await frame.getByLabel("New item").fill(title);
  await frame.getByRole("button", { name: "Add" }).click();
  await expect(frame.getByRole("listitem").filter({ hasText: title })).toBeVisible();
  await expect(page.getByText("Added")).toBeVisible();

  // Other data, and the network, are refused.
  await expect(frame.locator("#refused")).toContainText("PermissionDenied");
  await expect(frame.locator("#refused")).toContainText("ui:read:DocType");
  await expect(frame.locator("#network")).toHaveText("fetch blocked");

  // The desk's theme, and a change of it.
  const light = await background(page);
  await expect.poll(() => background(pluginFrame(page))).toBe(light);
  await page.evaluate(() => document.documentElement.classList.add("dark"));
  const dark = await background(page);
  expect(dark).not.toBe(light);
  await expect.poll(() => background(pluginFrame(page))).toBe(dark);
  await page.evaluate(() => document.documentElement.classList.remove("dark"));

  // The widget, on the home page.
  await page.goto("/app");
  await expect(page.frameLocator('iframe[title="Item count"]').getByText(/\d+ items/)).toBeVisible();
});

test("the page's CSP runs its own scripts in the null-origin frame and blocks the rest", async ({ playwright, baseURL }) => {
  // A response Playwright fulfils counts as a public address, so Chrome's
  // local network checks would refuse the page's (real) scripts from
  // 127.0.0.1: nothing to do with the CSP under test.
  const browser = await playwright.chromium.launch({ args: ["--disable-features=LocalNetworkAccessChecks,PrivateNetworkAccessChecks"] });
  const page = await (await browser.newContext({ baseURL })).newPage();
  const violations: string[] = [];
  page.on("console", (m) => {
    if (/Content Security Policy/i.test(m.text())) violations.push(m.text());
  });
  // Serve the page with its real headers, plus an inline script and one
  // from elsewhere that would mark the document if they ran.
  await page.route("**/api/plugin-ui/shopui/*/index.html", async (route) => {
    const res = await route.fetch();
    const body = (await res.text()).replace(
      "</body>",
      `<script>document.documentElement.dataset.inline = "ran"</script>` +
        `<script src="data:text/javascript,document.documentElement.dataset.remote='ran'"></script></body>`,
    );
    await route.fulfill({ response: res, body });
  });
  await login(page);
  await page.goto("/app/p/shopui/items");
  // Its own module script ran (loaded with CORS into an opaque origin).
  await expect(page.frameLocator('iframe[title="Items"]').getByText("Signed in as Administrator")).toBeVisible();
  const frame = pluginFrame(page);
  expect(await frame.evaluate(() => window.origin)).toBe("null");
  expect(await frame.evaluate(() => document.documentElement.dataset.inline ?? null)).toBeNull();
  expect(await frame.evaluate(() => document.documentElement.dataset.remote ?? null)).toBeNull();
  await expect.poll(() => violations.filter((v) => /script/i.test(v)).length).toBeGreaterThanOrEqual(2);
  await browser.close();
});

test("a page that leaves the plugin's files is closed, and its plugin disabled and audited", async ({ page }) => {
  await login(page);
  await page.goto("/app/p/navprobe/probe");
  await expect(page.frameLocator('iframe[title="Probe"]').getByText("ready")).toBeVisible();

  // The page navigates its own frame elsewhere (it could carry data in the URL).
  const frame = pluginFrame(page, "navprobe");
  await frame.evaluate(() => (location.href = "data:text/html,<p>elsewhere</p>")).catch(() => undefined);

  await expect(page.getByRole("alert").filter({ hasText: "Probe left Loom" })).toBeVisible();
  await expect(page.locator('iframe[title="Probe"]')).toHaveCount(0);
  const plugin = await (await page.request.get("/api/plugins/nav-probe")).json();
  expect(plugin.state).toBe("disabled");
  expect(plugin.audit.map((a: { action: string }) => a.action)).toContain("ui_navigated");
});

test("`loom plugin new --template ui` makes a React and shadcn page on the desk's theme", async ({ page, playwright, baseURL }) => {
  // What Studio starts generated pages from: the real CLI, packed and installed.
  const work = mkdtempSync(join(tmpdir(), "loom-ui-template-"));
  execFileSync(bin, ["plugin", "new", "team-tasks", "--template", "ui"], { cwd: work, stdio: "pipe" });
  const request = await playwright.request.newContext({ baseURL });
  await request.post("/api/auth/login", { data: ADMIN });
  await install(request, "team-tasks", join(work, "team-tasks"), "0.1.0");
  await expect.poll(async () => JSON.stringify(await (await request.get("/api/plugins/ui")).json())).toContain('"teamtasks"');
  await request.dispose();

  await login(page);
  await page.goto("/app/p/teamtasks/tasks");
  const frame = page.frameLocator('iframe[title="Tasks"]');
  await expect(frame.getByText("No tasks yet.")).toBeVisible();

  // shadcn's Button in the desk's primary colour.
  const deskPrimary = await page.evaluate(() => {
    const probe = document.createElement("div");
    probe.style.backgroundColor = "var(--primary)";
    document.body.append(probe);
    const colour = getComputedStyle(probe).backgroundColor;
    probe.remove();
    return colour;
  });
  const add = frame.getByRole("button", { name: "Add" });
  expect(await add.evaluate((b) => getComputedStyle(b).backgroundColor)).toBe(deskPrimary);

  // Read through the desk, changed through its routes.
  await frame.getByLabel("New task").fill("Write the release notes");
  await add.click();
  await expect(frame.getByRole("cell", { name: "Write the release notes" })).toBeVisible();
  await expect(page.getByText("Task added")).toBeVisible();
  await frame.getByRole("button", { name: "Done" }).click();
  await expect(frame.getByText("0 open of 1")).toBeVisible();
});

test("slots and field types run only while their plugin is trusted and enabled, and leave nothing mounted", async ({ page }) => {
  await login(page);
  // Not trusted: its pages work, its desk code doesn't load.
  await page.goto("/app/SHOPUI%20Item/new");
  await expect(page.getByLabel("Title")).toBeVisible();
  await expect(page.getByTestId("shop-badge")).toHaveCount(0);
  await expect(page.getByRole("group", { name: "Rating" })).toHaveCount(0);
  await expect(page.getByLabel("Rating")).toBeVisible();

  await page.goto("/app/plugins/shop-ui");
  await expect(page.getByText("Wants to run code in the desk")).toBeVisible();
  await page.getByRole("button", { name: "Trust it" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Trust it" }).click();
  await expect(page.getByText("Trusted to run in the desk")).toBeVisible();

  // Trusted: the navbar badge, a form action, and the rating field.
  await page.goto("/app/SHOPUI%20Item/new");
  await expect(page.getByTestId("shop-badge")).toHaveText("Shop UI");
  await page.getByRole("button", { name: "Ping" }).click();
  await expect(page.getByText("pong from SHOPUI Item")).toBeVisible();
  const title = `Rated ${Date.now()}`;
  await page.getByLabel("Title").fill(title);
  await page.getByRole("button", { name: "4 stars" }).click();
  await expect(page.getByRole("button", { name: "4 stars" })).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page).not.toHaveURL(/\/new$/);
  // Stored as the field's own type (Int), and shown again on reload.
  await page.reload();
  await expect(page.getByRole("button", { name: "4 stars" })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("button", { name: "5 stars" })).toHaveAttribute("aria-pressed", "false");
  const docUrl = page.url();
  const name = decodeURIComponent(docUrl.split("/").pop() ?? "");
  const doc = await page.request.get(`/api/resource/SHOPUI%20Item/${encodeURIComponent(name)}`);
  expect((await doc.json()).data.rating).toBe(4);

  // Leaks: on this form, the badge, the action and the field are mounted.
  await expect.poll(() => live(page)).toBe(3);
  // Leaving the form (in the app, no reload) unmounts the form's two.
  await page.getByRole("link", { name: "SHOPUI Item" }).first().click();
  await expect(page).toHaveURL(/\/app\/SHOPUI%20Item$/);
  await expect.poll(() => live(page)).toBe(1);

  // No longer trusted: everything unmounts, and the field is an Int again.
  await page.goto(docUrl);
  await expect.poll(() => live(page)).toBe(3);
  await page.request.post("/api/plugins/shop-ui/trust", { data: { trusted: false } });
  await expect.poll(() => live(page)).toBe(0);
  await expect(page.getByTestId("shop-badge")).toHaveCount(0);
  await expect(page.getByRole("group", { name: "Rating" })).toHaveCount(0);
  await expect(page.getByLabel("Rating")).toHaveValue("4");

  // Trusted again, then disabled: the same.
  await page.request.post("/api/plugins/shop-ui/trust", { data: { trusted: true } });
  await expect.poll(() => live(page)).toBe(3);
  await expect(page.getByRole("group", { name: "Rating" })).toBeVisible();
  const off = await page.request.post("/api/plugins/shop-ui/disable", { data: { reason: "leak test" } });
  expect(off.ok(), await off.text()).toBeTruthy();
  await expect.poll(() => live(page)).toBe(0);
  await expect(page.getByTestId("shop-badge")).toHaveCount(0);
  await expect(page.getByLabel("Rating")).toHaveValue("4");
});
