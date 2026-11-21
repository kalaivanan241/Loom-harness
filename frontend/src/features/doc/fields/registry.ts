import type { FieldType } from "@/lib/api/types";
import type { FieldControl } from "./types";

/** One control per FieldType. Apps register controls for new types with
 * `registerFieldControl`; unknown types fall back to the text control. */
const controls = new Map<FieldType | string, FieldControl>();

export function registerFieldControl(fieldtype: FieldType | string, control: FieldControl) {
  controls.set(fieldtype, control);
}

export function getFieldControl(fieldtype: FieldType | string): FieldControl | undefined {
  return controls.get(fieldtype) ?? controls.get("Data");
}
