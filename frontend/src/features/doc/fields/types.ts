import type { ComponentType } from "react";
import type { DocFieldMeta } from "@/lib/api/types";

export interface ControlProps {
  /** DOM id for the input, used by the label. */
  id: string;
  field: DocFieldMeta;
  value: unknown;
  onChange: (value: unknown) => void;
  onBlur?: () => void;
  readOnly: boolean;
  invalid?: boolean;
  /** Set for cells of a child-table grid: no label, compact. */
  compact?: boolean;
}

export type FieldControl = ComponentType<ControlProps>;
