import { z } from "zod";
import type { Filter, FilterOperator } from "@/lib/api/types";

const OPERATORS = [
  "=", "!=", ">", "<", ">=", "<=", "like", "not like", "in", "not in", "is", "is not", "between",
] as const satisfies readonly FilterOperator[];

const filterSchema = z.tuple([z.string(), z.enum(OPERATORS), z.unknown()]);

/** List state lives in the URL: `/app/Invoice?page=2&sort=grand_total&order=asc&filters=[...]`. */
export const listSearchSchema = z.object({
  page: z.coerce.number().int().min(1).optional().catch(undefined),
  size: z.coerce.number().int().refine((n) => [20, 50, 100, 500].includes(n)).optional().catch(undefined),
  sort: z.string().regex(/^[a-z_][a-z0-9_]*$/).optional().catch(undefined),
  order: z.enum(["asc", "desc"]).optional().catch(undefined),
  q: z.string().max(200).optional().catch(undefined),
  filters: z.array(filterSchema).optional().catch(undefined),
  cols: z.array(z.string()).optional().catch(undefined),
  view: z.string().optional().catch(undefined),
});

export type ListSearch = z.infer<typeof listSearchSchema>;

export function filtersOf(search: ListSearch): Filter[] {
  return (search.filters ?? []) as Filter[];
}

export const OPERATOR_LABELS: Record<FilterOperator, string> = {
  "=": "equals",
  "!=": "not equals",
  ">": ">",
  "<": "<",
  ">=": "≥",
  "<=": "≤",
  like: "contains",
  "not like": "does not contain",
  in: "is one of",
  "not in": "is not one of",
  is: "is empty",
  "is not": "is set",
  between: "between",
};
