import type { DocFieldMeta } from "@/lib/api/types";

export interface LayoutColumn {
  fields: DocFieldMeta[];
}

export interface LayoutSection {
  key: string;
  label: string;
  collapsible: boolean;
  columns: LayoutColumn[];
}

export interface LayoutTab {
  key: string;
  label: string;
  sections: LayoutSection[];
}

/** Split a DocType's flat field list into tabs → sections → columns. */
export function buildLayout(fields: DocFieldMeta[]): LayoutTab[] {
  const tabs: LayoutTab[] = [];
  let tab: LayoutTab = { key: "tab-0", label: "Details", sections: [] };
  let section: LayoutSection = { key: "sec-0", label: "", collapsible: false, columns: [{ fields: [] }] };
  tab.sections.push(section);
  tabs.push(tab);

  fields.forEach((f, i) => {
    if (f.fieldtype === "TabBreak") {
      tab = { key: `tab-${i}`, label: f.label || "Tab", sections: [] };
      section = { key: `sec-${i}`, label: "", collapsible: false, columns: [{ fields: [] }] };
      tab.sections.push(section);
      tabs.push(tab);
    } else if (f.fieldtype === "SectionBreak") {
      section = {
        key: `sec-${i}`,
        label: f.label ?? "",
        collapsible: f.collapsible,
        columns: [{ fields: [] }],
      };
      tab.sections.push(section);
    } else if (f.fieldtype === "ColumnBreak") {
      section.columns.push({ fields: [] });
    } else {
      section.columns[section.columns.length - 1]?.fields.push(f);
    }
  });

  return tabs
    .map((t) => ({
      ...t,
      sections: t.sections.filter((s) => s.columns.some((c) => c.fields.length > 0)),
    }))
    .filter((t) => t.sections.length > 0);
}
