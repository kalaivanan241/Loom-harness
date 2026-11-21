/** Client-side mirror of `loom_core::ident` rules, for instant feedback.
 * The server validates again when the DocType is saved. */

const RESERVED = new Set(
  (
    "all analyse analyze and any array as asc asymmetric authorization binary both case cast check collate collation " +
    "column concurrently constraint create cross current_catalog current_date current_role current_schema current_time " +
    "current_timestamp current_user default deferrable desc distinct do else end except false fetch for foreign freeze " +
    "from full grant group having ilike in initially inner intersect into is isnull join lateral leading left like limit " +
    "localtime localtimestamp natural not notnull null offset on only or order outer overlaps placing primary references " +
    "returning right select session_user similar some symmetric system_user table tablesample then to trailing true union " +
    "unique user using variadic verbose when where window with"
  ).split(" "),
);

const STANDARD = new Set([
  "id", "owner", "creation", "modified", "modified_by", "docstatus", "idx", "parent", "parentfield", "parenttype",
  "name", "doctype", "amended_from",
]);

export function fieldnameError(name: string): string | null {
  if (!name) return "A fieldname is required";
  if (!/^[a-z][a-z0-9_]{0,62}$/.test(name)) return "Use lowercase letters, digits and _, starting with a letter";
  if (RESERVED.has(name)) return `'${name}' is a reserved SQL word`;
  if (STANDARD.has(name)) return `'${name}' is a built-in field`;
  return null;
}

/** "Due Date" → "due_date" (keeps a valid identifier). */
export function toFieldname(label: string): string {
  let s = label
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "");
  if (/^\d/.test(s)) s = `f_${s}`;
  if (RESERVED.has(s) || STANDARD.has(s)) s = `${s}_field`;
  return s.slice(0, 63);
}
