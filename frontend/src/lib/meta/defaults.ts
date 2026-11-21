import type { DocTypeMeta } from "@/lib/api/types";
import { isLayout } from "./fields";

/** A new document with each field's default (child tables start empty). */
export function newDoc(meta: DocTypeMeta): Record<string, unknown> {
  const doc: Record<string, unknown> = {};
  for (const f of meta.fields) {
    if (isLayout(f)) continue;
    if (f.fieldtype === "Table") doc[f.fieldname] = [];
    else if (f.default !== null && f.default !== undefined && f.default !== "") {
      doc[f.fieldname] = f.fieldtype === "Check" ? Boolean(f.default) : f.default;
    }
  }
  return doc;
}
