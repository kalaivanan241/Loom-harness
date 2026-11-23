import { describe, expect, it } from "vitest";
import type { DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import { docSchema, validateField } from "./schema";

function field(p: Partial<DocFieldMeta> & Pick<DocFieldMeta, "fieldname" | "fieldtype">): DocFieldMeta {
  return {
    label: null, options: null, reqd: false, unique: false, read_only: false, hidden: false, set_only_once: false,
    default: null, in_list_view: false, in_standard_filter: false, fetch_from: null, depends_on: null,
    mandatory_depends_on: null, read_only_depends_on: null, collapsible: false, description: null, permlevel: 0,
    length: null, precision: null, allow_on_submit: false, ...p,
  };
}

const meta = {
  name: "Invoice",
  module: "Test",
  fields: [
    field({ fieldname: "customer", fieldtype: "Data", label: "Customer", reqd: true }),
    field({ fieldname: "email", fieldtype: "Data", length: 10 }),
    field({ fieldname: "amount", fieldtype: "Currency", label: "Amount" }),
    field({ fieldname: "qty", fieldtype: "Int" }),
    field({ fieldname: "status", fieldtype: "Select", options: "Open\nClosed" }),
    field({ fieldname: "reason", fieldtype: "Data", label: "Reason", mandatory_depends_on: 'eval:doc.status == "Closed"' }),
    field({ fieldname: "due", fieldtype: "Date" }),
    field({ fieldname: "settings", fieldtype: "JSON" }),
  ],
} as unknown as DocTypeMeta;

describe("docSchema", () => {
  const schema = docSchema(meta);

  it("accepts a valid document with missing optional fields", () => {
    expect(schema.safeParse({ customer: "Acme" }).success).toBe(true);
    expect(schema.safeParse({ customer: "Acme", amount: "12.50", qty: 3, status: "Open", due: "2026-01-31" }).success).toBe(true);
  });

  it("leaves a JSON field optional, and takes any JSON in it", () => {
    // An unset JSON field used to block every save of a new document.
    expect(schema.safeParse({ customer: "Acme" }).success).toBe(true);
    expect(schema.safeParse({ customer: "Acme", settings: { a: [1, 2] } }).success).toBe(true);
    expect(schema.safeParse({ customer: "Acme", settings: null }).success).toBe(true);
  });

  it("requires mandatory fields", () => {
    const r = schema.safeParse({ customer: "" });
    expect(r.success).toBe(false);
    expect(r.error?.issues[0]?.path).toEqual(["customer"]);
    expect(r.error?.issues[0]?.message).toBe("Customer is required");
  });

  it("applies mandatory_depends_on against the document", () => {
    expect(schema.safeParse({ customer: "A", status: "Open" }).success).toBe(true);
    const r = schema.safeParse({ customer: "A", status: "Closed" });
    expect(r.success).toBe(false);
    expect(r.error?.issues.map((i) => i.path[0])).toContain("reason");
  });

  it("checks types, options, lengths and currency format", () => {
    for (const bad of [
      { customer: "A", status: "Pending" },
      { customer: "A", email: "x".repeat(11) },
      { customer: "A", amount: "12.5.0" },
      { customer: "A", amount: "1000000000000" },
      { customer: "A", qty: 1.5 },
      { customer: "A", due: "31/01/2026" },
    ]) {
      expect(schema.safeParse(bad).success, JSON.stringify(bad)).toBe(false);
    }
  });

  it("keeps currency as an exact string", () => {
    const r = schema.safeParse({ customer: "A", amount: "123456789012.123456" });
    expect(r.success).toBe(true);
    expect((r.data as Record<string, unknown>).amount).toBe("123456789012.123456");
  });
});

describe("validateField", () => {
  it("returns a message for the first problem", () => {
    const qty = meta.fields[3]!;
    expect(validateField(qty, "abc", {})).toMatch(/whole number/);
    expect(validateField(qty, 4, {})).toBeUndefined();
    expect(validateField(meta.fields[0]!, "", {})).toBe("Customer is required");
  });
});
