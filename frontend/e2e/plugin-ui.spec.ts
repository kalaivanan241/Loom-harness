// P2 acceptance test 4: a plugin's page renders with the site's theme,
// reads data through the bridge within its permissions, and is refused
// other data; its CSP lets its own scripts run in the null-origin frame
// and blocks everything else.
//
// Needs DATABASE_URL (the site's database) so the fixture plugin can be
// installed with `loom plugin install`; LOOM_BIN overrides the binary.
import { execFileSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  expect,
  test,
  type APIRequestContext,
  type Frame,
  type Page,
} from "@playwright/test";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../..");
const fixture = resolve(here, "fixtures/shop-ui");
const bin = process.env.LOOM_BIN ?? resolve(repo, "target/debug/loom_cli");
const ADMIN = {
  email: "Administrator",
  password: process.env.LOOM_ADMIN_PASSWORD ?? "admin",
};

test.skip(
  !process.env.DATABASE_URL,
  "needs DATABASE_URL to install the fixture plugin",
);

async function login(page: Page) {
  await page.goto("/login");
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password").fill(ADMIN.password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app/);
}

async function install(request: APIRequestContext) {
  await request.post("/api/auth/login", { data: ADMIN });
  const plugins = (await (await request.get("/api/plugins")).json()) as {
    data: { name: string }[];
  };
  if (plugins.data.some((p) => p.name === "shop-ui")) return;
  execFileSync(bin, ["plugin", "pack", "--dir", fixture], { stdio: "pipe" });
  const out = execFileSync(
    bin,
    ["plugin", "install", resolve(fixture, "shop-ui-1.0.0.loomplugin")],
    { encoding: "utf8" },
  );
  const name = out.match(/Drafted changeset (\S+):/)?.[1];
  expect(name, out).toBeTruthy();
  for (const step of ["test", "approve", "apply"]) {
    const res = await request.post(`/api/changeset/${name}/${step}`, {
      data: { confirm: true },
    });
    expect(res.ok(), `${step}: ${await res.text()}`).toBeTruthy();
  }
  // Every process syncs on NOTIFY; wait until this one runs it.
  await expect
    .poll(
      async () =>
        (
          (await (await request.get("/api/plugins/ui")).json()) as {
            data: unknown[];
          }
        ).data.length,
    )
    .toBeGreaterThan(0);
}

function pluginFrame(page: Page): Frame {
  const frame = page
    .frames()
    .find((f) => f.url().includes("/api/plugin-ui/shopui/"));
  if (!frame) throw new Error("the plugin's frame isn't there");
  return frame;
}

const background = (where: Page | Frame) =>
  where.evaluate(() => getComputedStyle(document.body).backgroundColor);

test.beforeAll(async ({ playwright, baseURL }) => {
  const request = await playwright.request.newContext({ baseURL });
  await install(request);
  await request.dispose();
});

test("a plugin page reads its data through the desk, in the desk's theme, and nothing else", async ({
  page,
}) => {
  await login(page);
  await page.goto("/app/p/shopui/items");
  const frame = page.frameLocator('iframe[title="Items"]');
  await expect(frame.getByText("Signed in as Administrator")).toBeVisible();

  // Its own data, both ways.
  const title = `Bolt ${Date.now()}`;
  await frame.getByLabel("New item").fill(title);
  await frame.getByRole("button", { name: "Add" }).click();
  await expect(
    frame.getByRole("listitem").filter({ hasText: title }),
  ).toBeVisible();
  await expect(page.getByText("Added")).toBeVisible();

  // Other data, and the network, are refused.
  await expect(frame.locator("#refused")).toContainText("PermissionDenied");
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
  await expect(
    page.frameLocator('iframe[title="Item count"]').getByText(/\d+ items/),
  ).toBeVisible();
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

test("a plugin's slots and field types run in the desk only once a System Manager trusts it", async ({ page }) => {
  await login(page);
  // Not trusted: its pages work, its desk code doesn't load.
  await page.goto("/app/SHOPUI%20Item/new");
  await expect(page.getByLabel("Title")).toBeVisible();
  await expect(page.getByTestId("shop-badge")).toHaveCount(0);
  await expect(page.getByRole("group", { name: "Rating" })).toHaveCount(0);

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
  const name = decodeURIComponent(page.url().split("/").pop() ?? "");
  const doc = await page.request.get(`/api/resource/SHOPUI%20Item/${encodeURIComponent(name)}`);
  expect((await doc.json()).data.rating).toBe(4);
});
