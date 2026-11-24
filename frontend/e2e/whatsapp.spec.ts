// The WhatsApp Assistant example in the desk: its Inbox page (an iframe)
// lists conversations linked to customers and updates live as messages
// arrive, staff take over from it, and a trusted install adds a sidebar to
// the customer form.
//
// Needs DATABASE_URL and LOOM_E2E_SITE_DIR (run-local.sh sets both) to
// install the plugin and set its secrets with the CLI.
import { execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { cpSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test, type APIRequestContext, type Frame, type Page } from "@playwright/test";
import { login, unique } from "./support";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../..");
const bin = process.env.LOOM_BIN ?? resolve(repo, "target/debug/loom_cli");
const siteDir = process.env.LOOM_E2E_SITE_DIR ?? "";
const APP_SECRET = "e2e-app-secret";
const BUSINESS = "109876543210";

test.skip(!process.env.DATABASE_URL || !siteDir, "needs DATABASE_URL and LOOM_E2E_SITE_DIR (run-local.sh)");

/** POST a message to the webhook, signed as Meta signs it. */
async function deliver(request: APIRequestContext, from: string, name: string, id: string, body: string) {
  const payload = JSON.stringify({
    object: "whatsapp_business_account",
    entry: [
      {
        id: "WABA-1",
        changes: [
          {
            field: "messages",
            value: {
              messaging_product: "whatsapp",
              metadata: { phone_number_id: BUSINESS },
              contacts: [{ wa_id: from, profile: { name } }],
              messages: [{ id, from, timestamp: String(Math.floor(Date.now() / 1000)), type: "text", text: { body } }],
            },
          },
        ],
      },
    ],
  });
  const signature = `sha256=${createHmac("sha256", APP_SECRET).update(payload).digest("hex")}`;
  const res = await request.post("/api/public/wa/webhooks/whatsapp", {
    data: payload,
    headers: { "content-type": "application/json", "x-hub-signature-256": signature },
  });
  expect(res.status(), await res.text()).toBe(200);
}

function inbox(page: Page): Frame {
  const frame = page.frames().find((f) => f.url().includes("/api/plugin-ui/wa/"));
  if (!frame) throw new Error("the inbox frame isn't there");
  return frame;
}

test.beforeAll(async ({ playwright, baseURL }) => {
  const request = await playwright.request.newContext({ baseURL });
  await request.post("/api/auth/login", { data: { email: "Administrator", password: process.env.LOOM_ADMIN_PASSWORD ?? "admin" } });
  const installed = (await (await request.get("/api/plugins")).json()) as { data: { name: string }[] };
  if (!installed.data.some((p) => p.name === "whatsapp-assistant")) {
    // Built the way the README says: types for this site, then pack and install.
    const dir = mkdtempSync(join(tmpdir(), "wa-e2e-"));
    cpSync(resolve(repo, "examples/plugins/whatsapp-assistant"), dir, { recursive: true, filter: (p) => !p.includes("/dist") });
    execFileSync(bin, ["plugin", "types", "--dir", dir], { cwd: siteDir, stdio: "pipe" });
    execFileSync(bin, ["plugin", "pack", "--dir", dir], { cwd: siteDir, stdio: "pipe" });
    const out = execFileSync(bin, ["plugin", "install", resolve(dir, "whatsapp-assistant-1.0.0.loomplugin")], { cwd: siteDir, encoding: "utf8" });
    const changeset = out.match(/Drafted changeset (\S+):/)?.[1];
    expect(changeset, out).toBeTruthy();
    for (const step of ["test", "approve", "apply"]) {
      const res = await request.post(`/api/changeset/${changeset}/${step}`, { data: { confirm: true } });
      expect(res.ok(), `${step}: ${await res.text()}`).toBeTruthy();
    }
    for (const [name, value] of [["whatsapp_app_secret", APP_SECRET], ["whatsapp_token", "e2e-token"], ["whatsapp_verify_token", "e2e-verify"]]) {
      execFileSync(bin, ["plugin", "secret", "whatsapp-assistant", name!], { cwd: siteDir, input: value, stdio: ["pipe", "pipe", "pipe"] });
    }
    // No model on the e2e site: staff answer. The sidebar needs trust.
    expect((await request.put("/api/plugins/whatsapp-assistant/settings", { data: { bot_enabled: false } })).ok()).toBeTruthy();
    expect((await request.post("/api/plugins/whatsapp-assistant/trust", { data: { trusted: true } })).ok()).toBeTruthy();
  }
  await expect
    .poll(async () => JSON.stringify(await (await request.get("/api/plugins/ui")).json()))
    .toContain("customer-sidebar.js");
  await request.dispose();
});

test("the inbox lists conversations linked to customers and updates live", async ({ page }) => {
  await login(page);
  const phone = `4477009${Math.floor(10000 + Math.random() * 89999)}`;
  const name = unique("Ann");
  const customer = (await (await page.request.post("/api/resource/Customer", { data: { customer_name: name, mobile_no: `+${phone}` } })).json()).data;
  await deliver(page.request, phone, name, `wamid.${phone}.1`, "Where is my order?");

  await page.goto("/app/p/wa/inbox");
  await expect.poll(() => page.frames().some((f) => f.url().includes("/api/plugin-ui/wa/"))).toBe(true);
  const frame = inbox(page);
  // The queue worker stores it; the list shows it once it's there.
  await expect(frame.getByRole("button", { name: new RegExp(name) })).toBeVisible({ timeout: 15_000 });
  await frame.getByRole("button", { name: new RegExp(name) }).click();
  const thread = frame.locator(".messages");
  await expect(thread.getByText("Where is my order?")).toBeVisible();
  await expect(frame.getByRole("button", { name: "Customer" })).toBeVisible();

  // A new message appears without reloading.
  await deliver(page.request, phone, name, `wamid.${phone}.2`, "Hello, anyone there?");
  await expect(thread.getByText("Hello, anyone there?")).toBeVisible({ timeout: 15_000 });

  // A person takes over.
  await frame.getByRole("button", { name: "Take over" }).click();
  await expect(thread.getByText("Administrator took over the conversation")).toBeVisible();
  await expect(frame.getByRole("button", { name: "Hand back to assistant" })).toBeVisible();

  // The customer's form shows it in the sidebar (the plugin is trusted).
  await page.goto(`/app/Customer/${encodeURIComponent(customer.id)}`);
  await expect(page.getByText("Conversation with a person")).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText("“Administrator took over the conversation”")).toBeVisible();
  await page.getByRole("button", { name: "Open in inbox" }).click();
  await expect(page).toHaveURL(/\/app\/p\/wa\/inbox\?c=/);
});

test("the webhook refuses unsigned requests", async ({ request }) => {
  const res = await request.post("/api/public/wa/webhooks/whatsapp", { data: { entry: [] } });
  expect(res.status()).toBe(401);
  const verify = await request.get("/api/public/wa/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token=e2e-verify&hub.challenge=42");
  expect(await verify.text()).toBe("42");
});
