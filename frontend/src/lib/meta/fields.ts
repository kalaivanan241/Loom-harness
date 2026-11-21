import type { DocFieldMeta, DocTypeMeta, FieldType } from "@/lib/api/types";

export const LAYOUT_TYPES: FieldType[] = ["SectionBreak", "ColumnBreak", "TabBreak"];

export function isLayout(f: Pick<DocFieldMeta, "fieldtype">): boolean {
  return LAYOUT_TYPES.includes(f.fieldtype);
}

/** Fields that hold a value on the document (Table fields included). */
export function dataFields(meta: DocTypeMeta): DocFieldMeta[] {
  return meta.fields.filter((f) => !isLayout(f));
}

/** Fields stored in the DocType's own table (no layout, no child tables). */
export function columnFields(meta: DocTypeMeta): DocFieldMeta[] {
  return meta.fields.filter((f) => !isLayout(f) && f.fieldtype !== "Table");
}

export function fieldLabel(f: Pick<DocFieldMeta, "label" | "fieldname">): string {
  if (f.label) return f.label;
  return f.fieldname.replace(/_/g, " ").replace(/^\w/, (c) => c.toUpperCase());
}

export function selectOptions(f: Pick<DocFieldMeta, "options">): string[] {
  return (f.options ?? "")
    .split("\n")
    .map((o) => o.trim())
    .filter(Boolean);
}

export const NUMERIC_TYPES: FieldType[] = ["Int", "Float", "Currency", "Percent"];
export const TEXT_TYPES: FieldType[] = [
  "Data",
  "Text",
  "SmallText",
  "LongText",
  "Code",
  "TextEditor",
  "HTMLEditor",
  "Link",
  "DynamicLink",
  "Select",
  "Color",
  "Password",
];
export const DATE_TYPES: FieldType[] = ["Date", "Datetime", "Time"];

/** Columns for a list view: `in_list_view` fields, else the first four. */
export function listViewFields(meta: DocTypeMeta): DocFieldMeta[] {
  const marked = columnFields(meta).filter((f) => f.in_list_view);
  return marked.length > 0 ? marked : columnFields(meta).slice(0, 4);
}

export function titleOf(meta: DocTypeMeta, doc: Record<string, unknown>): string {
  const tf = meta.title_field;
  if (tf && doc[tf]) return String(doc[tf]);
  return String(doc.id ?? "");
}

/** Status-like Select fields get a coloured badge in lists. */
export function isStatusField(f: DocFieldMeta): boolean {
  return f.fieldtype === "Select" && (f.fieldname === "status" || f.fieldname.endsWith("_status"));
}

export type StatusTone = "green" | "blue" | "red" | "amber" | "gray";

export function statusTone(value: unknown): StatusTone {
  const v = String(value).toLowerCase();
  if (["open", "active", "enabled", "yes", "approved", "paid"].includes(v)) return "green";
  if (["closed", "completed", "done", "resolved", "submitted"].includes(v)) return "blue";
  if (["cancelled", "rejected", "disabled", "no", "overdue", "expired"].includes(v)) return "red";
  if (["pending", "draft", "on hold", "unpaid"].includes(v)) return "amber";
  return "gray";
}
