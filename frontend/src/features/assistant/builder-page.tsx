import { useEffect } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { ChevronLeft, Plus, Sparkles } from "lucide-react";
import { Button } from "@/components/ui/button";
import { assistantApi, assistantKeys, type SessionRow } from "@/lib/api/assistant";
import { cn } from "@/lib/utils";
import { useUi } from "@/stores/ui";
import { Conversation } from "./conversation";
import { ConversationList } from "./history";
import { SessionActions } from "./session-actions";
import { parseTime } from "./turns";

/** The App builder as a page: every conversation on the left, the open one
 * on the right. On a phone, one or the other. */
export function BuilderPage({ session }: { session: string | null }) {
  const navigate = useNavigate();
  const setPanelSession = useUi((s) => s.setAssistantSession);
  const status = useQuery({ queryKey: ["assistant-status"], queryFn: assistantApi.status, staleTime: 60_000 });
  const detail = useQuery({
    queryKey: assistantKeys.session(session ?? ""),
    queryFn: () => assistantApi.session(session!),
    enabled: Boolean(session),
    retry: false,
  });
  const disabled = status.data && !status.data.enabled ? (status.data.reason ?? "it is off") : null;
  const open = (id: string | null, replace = false) =>
    void navigate({ to: "/app/builder/{-$session}", params: { session: id ?? undefined }, replace });

  // The panel carries on with the conversation open here (if it's theirs).
  useEffect(() => {
    if (session && detail.data && !detail.data.archived) setPanelSession(session);
  }, [session, detail.data, setPanelSession]);

  return (
    <div className="flex h-full min-h-0">
      <aside aria-label="Conversations" className={cn("w-full shrink-0 flex-col border-r md:flex md:w-80", session ? "hidden" : "flex")}>
        <div className="flex items-center gap-2 border-b px-4 py-3">
          <Sparkles className="size-4 text-primary" />
          <h1 className="flex-1 text-base font-semibold tracking-tight">App builder</h1>
          <Button size="sm" variant="outline" onClick={() => open(null)}>
            <Plus className="size-4" /> New
          </Button>
        </div>
        <ConversationList activeId={session} onOpen={(id) => open(id)} />
      </aside>

      <section aria-label="Conversation" className={cn("min-w-0 flex-1 flex-col md:flex", session ? "flex" : "hidden")}>
        <header className="flex items-center gap-2 border-b px-4 py-2.5">
          <Button variant="ghost" size="icon" className="size-8 md:hidden" asChild>
            <Link to="/app/builder/{-$session}" params={{ session: undefined }} aria-label="All conversations">
              <ChevronLeft className="size-4" />
            </Link>
          </Button>
          <div className="min-w-0 flex-1">
            <h2 className="truncate text-sm font-semibold" data-testid="conversation-title">
              {session ? (detail.data?.title ?? " ") : "New conversation"}
            </h2>
            {detail.data && <Meta session={detail.data} />}
          </div>
          {detail.data && <SessionActions session={detail.data} onArchived={() => open(null)} />}
        </header>
        <Conversation key={session ? "open" : "new"} sessionId={session} onSessionCreated={(id) => open(id, true)} disabledReason={disabled} />
      </section>
    </div>
  );
}

/** Who started it and when, what it proposed, and what it cost. */
function Meta({ session: s }: { session: SessionRow }) {
  const started = parseTime(s.created);
  const applied = s.changesets.filter((c) => c.status === "Applied").length;
  const parts = [
    s.owner,
    started ? `started ${started.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" })}` : null,
    s.changesets.length ? `${s.changesets.length} changeset${s.changesets.length === 1 ? "" : "s"}${applied ? `, ${applied} applied` : ""}` : null,
    s.tool_calls ? `${s.tool_calls} steps` : null,
    s.cost_usd ? `$${s.cost_usd.toFixed(2)}` : null,
    s.archived ? "archived" : null,
  ].filter(Boolean);
  return <p className="truncate text-xs text-muted-foreground">{parts.join(" · ")}</p>;
}
