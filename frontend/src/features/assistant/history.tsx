import { useEffect, useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Archive, Loader2, MessageSquareText, Search } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { assistantApi, assistantKeys, type SessionQuery, type SessionRow } from "@/lib/api/assistant";
import { relativeTime } from "@/lib/meta/format";
import { cn } from "@/lib/utils";
import { isSystemManager, useSession } from "@/stores/session";
import { STATUS_STYLE } from "@/features/changeset/changeset-card";
import { SessionActions } from "./session-actions";
import { period, type Period } from "./turns";

const PERIODS: Period[] = ["Today", "Yesterday", "Previous 7 days", "Previous 30 days", "Older"];

/** The App builder's conversations: searchable, newest first, by when they
 * were last active. System Managers can also read everyone's. */
export function ConversationList({ activeId, onOpen }: { activeId: string | null; onOpen: (id: string) => void }) {
  const { user, roles } = useSession();
  const manager = isSystemManager(roles, user);
  const [text, setText] = useState("");
  const [q, setQ] = useState("");
  const [archived, setArchived] = useState(false);
  const [scope, setScope] = useState<"mine" | "all">("mine");
  useEffect(() => {
    const t = setTimeout(() => setQ(text.trim()), 250);
    return () => clearTimeout(t);
  }, [text]);

  const query: SessionQuery = { q, archived, scope };
  const list = useQuery({
    queryKey: assistantKeys.list(query),
    queryFn: () => assistantApi.sessions(query),
    placeholderData: keepPreviousData,
    // While one is working, keep its row current.
    refetchInterval: (r) => (r.state.data?.some((s) => s.working) ? 3000 : false),
  });
  const rows = list.data ?? [];
  const groups = PERIODS.map((p) => ({ period: p, rows: rows.filter((r) => period(r.modified) === p) })).filter((g) => g.rows.length > 0);

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="space-y-2 border-b p-3">
        <div className="relative">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            aria-label="Search conversations"
            placeholder="Search conversations"
            className="pl-8"
            value={text}
            onChange={(e) => setText(e.target.value)}
          />
        </div>
        <div className="flex items-center gap-1 text-xs">
          {manager && (
            <div className="flex rounded-md border p-0.5" role="group" aria-label="Whose conversations">
              {(["mine", "all"] as const).map((s) => (
                <button
                  key={s}
                  type="button"
                  aria-pressed={scope === s}
                  onClick={() => setScope(s)}
                  className={cn("rounded px-2 py-0.5", scope === s ? "bg-muted font-medium text-foreground" : "text-muted-foreground hover:text-foreground")}
                >
                  {s === "mine" ? "Mine" : "Everyone"}
                </button>
              ))}
            </div>
          )}
          <Button
            variant="ghost"
            size="sm"
            className={cn("ml-auto h-7 gap-1 px-2 text-xs", archived ? "bg-muted text-foreground" : "text-muted-foreground")}
            aria-pressed={archived}
            onClick={() => setArchived((a) => !a)}
          >
            <Archive className="size-3.5" /> Archived
          </Button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-2" aria-busy={list.isFetching}>
        {list.isPending && (
          <div className="space-y-2 p-1">
            {[0, 1, 2].map((i) => (
              <Skeleton key={i} className="h-12 w-full" />
            ))}
          </div>
        )}
        {list.error && <p className="p-3 text-sm text-destructive">{list.error.message}</p>}
        {list.data && rows.length === 0 && (
          <div className="flex flex-col items-center gap-2 px-4 py-10 text-center text-sm text-muted-foreground">
            <MessageSquareText className="size-6" />
            {q ? `Nothing matches “${q}”.` : archived ? "No archived conversations." : "Your conversations with the App builder will be listed here."}
          </div>
        )}
        {groups.map((g) => (
          <section key={g.period} className="mb-3">
            <h3 className="px-2 pb-1 text-[11px] font-medium tracking-wide text-muted-foreground uppercase">{g.period}</h3>
            <ul className="space-y-0.5" aria-label={g.period}>
              {g.rows.map((s) => (
                <Row key={s.id} session={s} active={s.id === activeId} showOwner={scope === "all"} mine={s.owner === user} onOpen={onOpen} />
              ))}
            </ul>
          </section>
        ))}
      </div>
    </div>
  );
}

function Row({ session: s, active, showOwner, mine, onOpen }: { session: SessionRow; active: boolean; showOwner: boolean; mine: boolean; onOpen: (id: string) => void }) {
  const latest = s.changesets[s.changesets.length - 1];
  const detail = [showOwner ? s.owner : null, s.changesets.length > 1 ? `${s.changesets.length} changesets` : null, relativeTime(s.modified)].filter(Boolean).join(" · ");
  return (
    <li className={cn("group flex items-center gap-1 rounded-md pr-1", active ? "bg-muted" : "hover:bg-muted/60")}>
      <button
        type="button"
        onClick={() => onOpen(s.id)}
        aria-current={active ? "true" : undefined}
        className="min-w-0 flex-1 rounded-md px-2 py-1.5 text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
      >
        <span className="flex items-center gap-1.5">
          <span className="truncate text-sm font-medium">{s.title}</span>
          {s.working && <Loader2 className="size-3 shrink-0 animate-spin text-primary" aria-label="Working" />}
        </span>
        <span className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <span className="truncate">{detail}</span>
        </span>
      </button>
      {latest && (
        <Badge variant="secondary" className={cn("shrink-0 px-1.5 py-0 text-[10px]", STATUS_STYLE[latest.status])} title={`${latest.name}: ${latest.status}`}>
          {latest.status}
        </Badge>
      )}
      {mine && (
        <div className={cn("transition-opacity", active ? "opacity-100" : "opacity-100 md:opacity-0 md:group-focus-within:opacity-100 md:group-hover:opacity-100")}>
          <SessionActions session={s} />
        </div>
      )}
    </li>
  );
}
