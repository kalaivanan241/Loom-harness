// Helpers the parity specs share.
import { expect, type APIRequestContext, type Page } from "@playwright/test";

export const ADMIN = { email: "Administrator", password: process.env.LOOM_ADMIN_PASSWORD ?? "admin" };

/** Sign in through the login page. */
export async function login(page: Page, email = ADMIN.email, password = ADMIN.password) {
  await page.goto("/login");
  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app/);
}

/** Pick `option` in the Radix select labelled `label`. */
export async function choose(page: Page, label: string | RegExp, option: string | RegExp) {
  await page.getByRole("combobox", { name: label }).click();
  await page.getByRole("option", { name: option }).click();
}

/** Pick `value` in a Link field's searchable combobox. */
export async function chooseLink(page: Page, label: string | RegExp, value: string) {
  await page.getByRole("combobox", { name: label }).click();
  await page.getByPlaceholder(/Search/).last().fill(value);
  await page.getByRole("option", { name: value, exact: true }).click();
}

/** Create a document through the API; returns its id. */
export async function create(request: APIRequestContext, doctype: string, doc: Record<string, unknown>): Promise<string> {
  const res = await request.post(`/api/resource/${doctype}`, { data: doc });
  expect(res.ok(), await res.text()).toBeTruthy();
  return ((await res.json()) as { data: { id: string } }).data.id;
}

/** A user with `roles` and a password (created once). */
export async function user(request: APIRequestContext, email: string, roles: string[], password = "parity-pass-1") {
  const exists = await request.get(`/api/resource/User/${email}`);
  if (!exists.ok()) {
    await create(request, "User", { id: email, email, full_name: email.split("@")[0], enabled: 1, roles_json: roles, new_password: password });
  }
  return { email, password };
}

/** A name nobody else used in this run. */
export const unique = (prefix: string) => `${prefix} ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
