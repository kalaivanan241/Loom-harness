import { z } from "zod";
import type { DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import { evaluateCondition } from "./depends";
import { fieldLabel, isLayout, selectOptions } from "./fields";

/**
 * zod schemas generated from DocType metadata, used for TanStack Form
 * validation and for checking API responses. The server stays
 * authoritative; this gives immediate feedback in the browser.
 */

const DECIMAL = /^-?\d{1,12}(\.\d+)?$/;

function isEmpty(v: unknown): boolean {
  return v === undefined || v === null || v === "" || (Array.isArray(v) && v.length === 0);
}

/** Schema for one field's value, ignoring "required" (see `docSchema`). */
export function fieldValueSchema(f: DocFieldMeta, childSchemas?: Map<string, z.ZodType>): z.ZodType {
  const optional = <T extends z.ZodType>(s: T) => z.union([s, z.null(), z.literal("")]).optional();
  switch (f.fieldtype) {
    case "Int":
      return optional(
        z.union([
          z.number().int(),
          z.string().regex(/^-?\d+$/, "Must be a whole number"),
        ]),
      );
    case "Float":
    case "Percent":
      return optional(z.union([z.number(), z.string().regex(/^-?\d+(\.\d+)?([eE][-+]?\d+)?$/, "Must be a number")]));
    case "Currency": {
      const places = Math.min(f.precision ?? 2, 6);
      return optional(
        z.union([z.string(), z.number()]).refine(
          (v) => DECIMAL.test(String(v).trim()),
          `Must be an amount with at most 12 digits before the point (${places} decimals)`,
        ),
      );
    }
    case "Check":
      return z.union([z.boolean(), z.literal(0), z.literal(1), z.null()]).optional();
    case "Select": {
      const opts = selectOptions(f);
      if (opts.length === 0) return optional(z.string());
      return optional(z.string().refine((v) => opts.includes(v), `Must be one of: ${opts.join(", ")}`));
    }
    case "Date":
      return optional(z.string().regex(/^\d{4}-\d{2}-\d{2}/, "Must be a date (YYYY-MM-DD)"));
    case "Datetime":
      return optional(z.string().regex(/^\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}/, "Must be a date and time"));
    case "Time":
      return optional(z.string().regex(/^\d{2}:\d{2}(:\d{2})?/, "Must be a time (HH:MM)"));
    case "JSON":
    case "Geolocation":
      // Optional like every other type: an unset JSON field is fine.
      return z.unknown().optional();
    case "Table": {
      const child = f.options ? childSchemas?.get(f.options) : undefined;
      return z.union([z.array(child ?? z.record(z.string(), z.unknown())), z.null()]).optional();
    }
    default: {
      const s = z.string();
      return optional(f.length ? s.max(f.length, `At most ${f.length} characters`) : s);
    }
  }
}

/** Schema for a whole document. Required and `mandatory_depends_on` rules
 * are evaluated against the document being validated. */
export function docSchema(meta: DocTypeMeta, childSchemas?: Map<string, z.ZodType>) {
  const fields = meta.fields.filter((f) => !isLayout(f));
  const shape: Record<string, z.ZodType> = {};
  for (const f of fields) shape[f.fieldname] = fieldValueSchema(f, childSchemas);

  return z
    .looseObject(shape)
    .superRefine((doc, ctx) => {
      for (const f of fields) {
        if (f.hidden && !f.reqd) continue;
        const depends = f.depends_on ? evaluateCondition(f.depends_on, doc) : true;
        const required =
          (f.reqd || (f.mandatory_depends_on ? evaluateCondition(f.mandatory_depends_on, doc) : false)) && depends;
        if (required && isEmpty(doc[f.fieldname])) {
          ctx.addIssue({
            code: "custom",
            path: [f.fieldname],
            message: `${fieldLabel(f)} is required`,
          });
        }
      }
    });
}

/** Schema for a child table row (DocTypes marked `is_child_table`). */
export function rowSchema(meta: DocTypeMeta) {
  return docSchema(meta);
}

/** Validate one field in the context of the document; returns a message. */
export function validateField(f: DocFieldMeta, value: unknown, doc: Record<string, unknown>): string | undefined {
  const depends = f.depends_on ? evaluateCondition(f.depends_on, doc) : true;
  const required =
    (f.reqd || (f.mandatory_depends_on ? evaluateCondition(f.mandatory_depends_on, doc) : false)) && depends;
  if (required && isEmpty(value)) return `${fieldLabel(f)} is required`;
  if (isEmpty(value)) return undefined;
  const r = fieldValueSchema(f).safeParse(value);
  return r.success ? undefined : (r.error.issues[0]?.message ?? "Invalid value");
}
