import { Copy, MoreHorizontal, Pencil, Plus, Star, StarOff, Trash2, Users } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { ListView, ViewKind } from "@/lib/api/list-views";
import type { DocTypeMeta } from "@/lib/api/types";
import { cn } from "@/lib/utils";
import { KINDS, kindOf, unavailable } from "./kinds";

/** The list's views as tabs: the plain list, then the shared views and the
 * person's own, and ＋ to make one of each type. */
export function ViewBar({
  meta,
  views,
  activeId,
  onSelect,
  onNew,
  onEdit,
  onDuplicate,
  onToggleDefault,
  onDelete,
}: {
  meta: DocTypeMeta;
  views: ListView[];
  activeId: string | null;
  onSelect: (view: ListView | null) => void;
  onNew: (kind: ViewKind) => void;
  onEdit: (view: ListView) => void;
  onDuplicate: (view: ListView) => void;
  onToggleDefault: (view: ListView) => void;
  onDelete: (view: ListView) => void;
}) {
  const AllIcon = kindOf("table").icon;
  return (
    <div className="flex items-center gap-1.5 overflow-x-auto px-4 pt-2 pb-0.5 md:px-6" role="tablist" aria-label="Views">
      <Tab active={!activeId} onClick={() => onSelect(null)}>
        <AllIcon className="size-3.5" /> All
      </Tab>
      {views.map((v) => {
        const Icon = kindOf(v.kind).icon;
        const active = v.id === activeId;
        return (
          <div key={v.id} className={cn("group flex shrink-0 items-center rounded-full border", active ? "border-primary/40 bg-primary/10" : "hover:bg-muted")}>
            <button
              type="button"
              role="tab"
              aria-selected={active}
              onClick={() => onSelect(v)}
              className={cn("flex items-center gap-1.5 py-1 pr-1 pl-3 text-sm whitespace-nowrap", active ? "font-medium text-primary" : "text-foreground")}
              title={`${kindOf(v.kind).label}${v.shared ? " · shared with everyone" : " · only you"}`}
            >
              <Icon className="size-3.5" />
              {v.name}
              {v.is_default && <Star className="size-3 fill-current text-amber-500" aria-label="opens first" />}
              {v.shared && <Users className="size-3 text-muted-foreground" aria-label="shared" />}
            </button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="icon" className="mr-0.5 size-6 rounded-full" aria-label={`Options for ${v.name}`}>
                  <MoreHorizontal className="size-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="start">
                <DropdownMenuLabel className="text-xs font-normal text-muted-foreground">
                  {kindOf(v.kind).label} · {v.shared ? "shared with everyone" : "only you"}
                </DropdownMenuLabel>
                <DropdownMenuSeparator />
                {v.editable && (
                  <DropdownMenuItem onSelect={() => onEdit(v)}>
                    <Pencil /> Edit view…
                  </DropdownMenuItem>
                )}
                <DropdownMenuItem onSelect={() => onDuplicate(v)}>
                  <Copy /> Duplicate as my own…
                </DropdownMenuItem>
                {v.editable && (
                  <DropdownMenuItem onSelect={() => onToggleDefault(v)}>
                    {v.is_default ? <StarOff /> : <Star />} {v.is_default ? "Don't open first" : "Open first"}
                  </DropdownMenuItem>
                )}
                {v.editable && (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem variant="destructive" onSelect={() => onDelete(v)}>
                      <Trash2 /> Delete view
                    </DropdownMenuItem>
                  </>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        );
      })}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" size="icon" className="size-8 shrink-0 rounded-full" aria-label="New view">
            <Plus className="size-4" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="w-56">
          <DropdownMenuLabel className="text-xs font-normal text-muted-foreground">New view</DropdownMenuLabel>
          {KINDS.map((k) => {
            const why = unavailable(k.kind, meta);
            return (
              <DropdownMenuItem key={k.kind} disabled={Boolean(why)} onSelect={() => onNew(k.kind)}>
                <k.icon />
                <span className="flex flex-col">
                  {k.label}
                  <span className="text-xs text-muted-foreground">{why ?? k.hint}</span>
                </span>
              </DropdownMenuItem>
            );
          })}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

function Tab({ active, onClick, children }: { active: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <button
      type="button"
      role="tab"
      aria-selected={active}
      onClick={onClick}
      className={cn(
        "flex shrink-0 items-center gap-1.5 rounded-full border px-3 py-1 text-sm whitespace-nowrap",
        active ? "border-primary/40 bg-primary/10 font-medium text-primary" : "hover:bg-muted",
      )}
    >
      {children}
    </button>
  );
}
