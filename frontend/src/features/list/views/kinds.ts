import { ChartGantt, LayoutGrid, SquareKanban, Table2, type LucideIcon } from "lucide-react";
import type { DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import type { ViewConfig, ViewKind } from "@/lib/api/list-views";
import { columnFields, listViewFields } from "@/lib/meta/fields";

export const KINDS: { kind: ViewKind; label: string; icon: LucideIcon; hint: string }[] = [
  { kind: "table", label: "Table", icon: Table2, hint: "Rows and columns" },
  { kind: "gallery", label: "Gallery", icon: LayoutGrid, hint: "Cards with a picture" },
  { kind: "board", label: "Board", icon: SquareKanban, hint: "Columns by a field; drag cards across" },
  { kind: "timeline", label: "Timeline", icon: ChartGantt, hint: "Bars along dates" },
];

export function kindOf(kind: ViewKind) {
  return KINDS.find((k) => k.kind === kind) ?? KINDS[0]!;
}

/** Fields a board's columns (or a timeline's lanes) can come from. */
export function groupableFields(meta: DocTypeMeta): DocFieldMeta[] {
  return columnFields(meta).filter((f) => ["Select", "Link", "Check", "Data"].includes(f.fieldtype));
}

export function dateFields(meta: DocTypeMeta): DocFieldMeta[] {
  return columnFields(meta).filter((f) => f.fieldtype === "Date" || f.fieldtype === "Datetime");
}

export function imageFields(meta: DocTypeMeta): DocFieldMeta[] {
  return columnFields(meta).filter((f) => f.fieldtype === "AttachImage" || f.fieldtype === "Attach");
}

export function selectFields(meta: DocTypeMeta): DocFieldMeta[] {
  return columnFields(meta).filter((f) => f.fieldtype === "Select");
}

/** Fields worth showing on a card: not the title (the card's heading), not
 * long text, not files. */
export function cardableFields(meta: DocTypeMeta): DocFieldMeta[] {
  return columnFields(meta).filter(
    (f) => f.fieldname !== meta.title_field && !f.hidden && !["LongText", "TextEditor", "HTMLEditor", "Code", "JSON", "Password", "Attach", "AttachImage"].includes(f.fieldtype),
  );
}

const STARTS = /(^|_)(start|starts|from|begin|begins|open|opened|planned)(_|$)/;
const ENDS = /(^|_)(end|ends|due|to|until|close|closed|finish|deadline|expiry|expires)(_|$)/;

/** A new view's configuration: the fields that fit best. */
export function defaultConfig(kind: ViewKind, meta: DocTypeMeta): ViewConfig {
  // The list's columns first, then other short fields, up to three.
  const cardable = cardableFields(meta);
  const cards = [...listViewFields(meta).filter((f) => cardable.includes(f)), ...cardable]
    .map((f) => f.fieldname)
    .filter((n, i, all) => all.indexOf(n) === i)
    .slice(0, 4);
  switch (kind) {
    case "table":
      return { columns: listViewFields(meta).map((f) => f.fieldname) };
    case "board": {
      const group = selectFields(meta)[0] ?? groupableFields(meta).find((f) => f.fieldtype === "Link") ?? groupableFields(meta)[0];
      return { group_by: group?.fieldname ?? "owner", card_fields: cards.filter((c) => c !== group?.fieldname).slice(0, 3) };
    }
    case "gallery":
      return { image_field: imageFields(meta)[0]?.fieldname, card_fields: cards.slice(0, 2), card_size: "medium" };
    case "timeline": {
      // A start-like and an end-like date when the names say so.
      const dates = dateFields(meta);
      const start = dates.find((f) => STARTS.test(f.fieldname)) ?? dates.find((f) => !ENDS.test(f.fieldname)) ?? dates[0];
      const end = dates.find((f) => f !== start && ENDS.test(f.fieldname)) ?? dates.find((f) => f !== start);
      return { start_field: start?.fieldname, end_field: end?.fieldname, scale: "month" };
    }
  }
}

/** Why a kind can't be used on this DocType, if it can't. */
export function unavailable(kind: ViewKind, meta: DocTypeMeta): string | null {
  if (kind === "timeline" && dateFields(meta).length === 0) return `${meta.name} has no date fields`;
  return null;
}

/** The fields a view needs to fetch. */
export function viewFields(meta: DocTypeMeta, c: ViewConfig): string[] {
  const names = ["id", "owner", "modified", ...(c.card_fields ?? []), c.group_by, c.image_field, c.start_field, c.end_field, c.color_by];
  if (meta.title_field) names.push(meta.title_field);
  if (meta.is_submittable) names.push("docstatus");
  return [...new Set(names.filter((n): n is string => Boolean(n)))];
}
