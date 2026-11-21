import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Check, ChevronsUpDown, ExternalLink } from "lucide-react";
import { Link } from "@tanstack/react-router";
import { Button } from "@/components/ui/button";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { api } from "@/lib/api/resource";
import { docKeys } from "@/lib/api/keys";
import { cn } from "@/lib/utils";
import type { ControlProps } from "./types";

function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

/** Async combobox over the linked DocType, searching its id/title fields. */
export function LinkControl({ id, field, value, onChange, readOnly, invalid, compact }: ControlProps) {
  const target = field.options ?? "";
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 200);
  const current = value === null || value === undefined ? "" : String(value);

  const { data = [], isFetching } = useQuery({
    queryKey: [...docKeys.lists(target), "link-search", term],
    queryFn: ({ signal }) => api.list(target, { fields: ["id"], limit: 20, search: term || undefined }, signal),
    enabled: open && Boolean(target),
    staleTime: 30_000,
  });

  return (
    <div className="flex items-center gap-1">
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <Button
            id={id}
            type="button"
            variant="outline"
            role="combobox"
            aria-expanded={open}
            aria-invalid={invalid || undefined}
            disabled={readOnly}
            className={cn("w-full justify-between font-normal", compact && "h-8 border-transparent shadow-none", !current && "text-muted-foreground")}
          >
            <span className="truncate">{current || `Select ${target}…`}</span>
            <ChevronsUpDown className="size-4 opacity-50" />
          </Button>
        </PopoverTrigger>
        <PopoverContent className="w-(--radix-popover-trigger-width) min-w-64 p-0" align="start">
          <Command shouldFilter={false}>
            <CommandInput placeholder={`Search ${target}…`} value={search} onValueChange={setSearch} />
            <CommandList>
              <CommandEmpty>{isFetching ? "Searching…" : "No results"}</CommandEmpty>
              <CommandGroup>
                {current && (
                  <CommandItem
                    value="__clear__"
                    onSelect={() => {
                      onChange(null);
                      setOpen(false);
                    }}
                  >
                    <span className="text-muted-foreground">Clear</span>
                  </CommandItem>
                )}
                {data.map((row) => {
                  const rid = String(row.id);
                  return (
                    <CommandItem
                      key={rid}
                      value={rid}
                      onSelect={() => {
                        onChange(rid);
                        setOpen(false);
                      }}
                    >
                      <Check className={cn("size-4", rid === current ? "opacity-100" : "opacity-0")} />
                      {rid}
                    </CommandItem>
                  );
                })}
              </CommandGroup>
            </CommandList>
          </Command>
        </PopoverContent>
      </Popover>
      {current && !compact && (
        <Button asChild variant="ghost" size="icon" className="size-8 shrink-0" aria-label={`Open ${current}`}>
          <Link to="/app/$doctype/$name" params={{ doctype: target, name: current }}>
            <ExternalLink className="size-4" />
          </Link>
        </Button>
      )}
    </div>
  );
}
