import { describe, expect, it } from "vitest";
import { findPage } from "./plugin-ui-page";
import type { UiEntry } from "./ui-api";
import { parseMessage } from "./ui-frame";

describe("parseMessage", () => {
  it("passes what the bridge does and drops the rest", () => {
    expect(parseMessage({ id: 1, op: "call", service: "docs", method: "list", args: ["Item"] })).toEqual({
      id: 1, op: "call", service: "docs", method: "list", args: ["Item"],
    });
    expect(parseMessage({ id: 1, op: "call", service: "kv", method: "set", args: [] })).toBeNull();
    // Reads only: a page changes data through its plugin's routes.
    expect(parseMessage({ id: 1, op: "call", service: "docs", method: "insert", args: [{}] })).toBeNull();
    expect(parseMessage({ id: 1, op: "call", service: "docs", method: "update", args: ["Item", "x", {}] })).toBeNull();
    expect(parseMessage({ id: 2, op: "api", method: "GET", path: "/orders/1" })).toMatchObject({ path: "/orders/1" });
    expect(parseMessage({ id: 2, op: "api", method: "GET", path: "/../../api/resource/User" })).toBeNull();
    expect(parseMessage({ id: 2, op: "api", method: "TRACE", path: "/x" })).toBeNull();
    expect(parseMessage({ op: "navigate", href: "/app/Customer" })).toEqual({ op: "navigate", href: "/app/Customer" });
    expect(parseMessage({ op: "navigate", href: "https://evil.example.com" })).toBeNull();
    expect(parseMessage({ op: "navigate", href: "/apply" })).toBeNull();
    expect(parseMessage({ op: "listen", topic: "stock.low" })).toEqual({ op: "listen", topic: "stock.low" });
    expect(parseMessage({ op: "listen", topic: "plugin:other:x" })).toBeNull();
    expect(parseMessage({ op: "toast", message: "x".repeat(500), kind: "evil" })).toEqual({ op: "toast", message: "x".repeat(300), kind: "info" });
    expect(parseMessage("hello")).toBeNull();
  });
});

describe("findPage", () => {
  const page = (key: string): UiEntry => ({
    plugin: "shop", namespace: "shop", version: "1.0.0", kind: "page", key, title: key, entry: "index.html", size: null,
  });
  it("takes the longest route that matches, and passes the rest on", () => {
    const pages = [page("orders"), page("orders/late")];
    expect(findPage(pages, "shop", "orders")).toEqual({ page: pages[0], rest: "" });
    expect(findPage(pages, "shop", "orders/42")).toEqual({ page: pages[0], rest: "/42" });
    expect(findPage(pages, "shop", "orders/late")).toEqual({ page: pages[1], rest: "" });
    expect(findPage(pages, "shop", "ordersx")).toBeNull();
    expect(findPage(pages, "other", "orders")).toBeNull();
  });
});
