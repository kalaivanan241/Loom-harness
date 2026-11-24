import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { ArrowLeft, History, Maximize2, Plus, Sparkles } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { assistantApi, assistantKeys } from "@/lib/api/assistant";
import { useUi } from "@/stores/ui";
import { Conversation } from "./conversation";
import { ConversationList } from "./history";
import { SessionActions } from "./session-actions";

/** The App builder beside any page: the current conversation, or the
 * history to pick another from. The full page is /app/builder. */
export function AssistantPanel() {
  const open = useUi((s) => s.assistantOpen);
  const setOpen = useUi((s) => s.setAssistantOpen);
  const sessionId = useUi((s) => s.assistantSession);
  const setSessionId = useUi((s) => s.setAssistantSession);
  const [view, setView] = useState<"chat" | "history">("chat");
  const navigate = useNavigate();
  const status = useQuery({ queryKey: ["assistant-status"], queryFn: assistantApi.status, enabled: open, staleTime: 60_000 });
  const session = useQuery({
    queryKey: assistantKeys.session(sessionId ?? ""),
    queryFn: () => assistantApi.session(sessionId!),
    enabled: open && Boolean(sessionId),
    retry: false,
  });
  // A conversation that's gone (or someone else's): start afresh.
  useEffect(() => {
    if (session.error) setSessionId(null);
  }, [session.error, setSessionId]);
  const disabled = status.data && !status.data.enabled ? (status.data.reason ?? "it is off") : null;

  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetContent className="flex w-full flex-col gap-0 p-0 sm:max-w-xl" aria-describedby="assistant-desc">
        <SheetHeader className="space-y-0 border-b px-3 py-2.5">
          <div className="flex items-center gap-1 pr-8">
            {view === "history" ? (
              <Button variant="ghost" size="icon" className="size-8" aria-label="Back to the conversation" onClick={() => setView("chat")}>
                <ArrowLeft className="size-4" />
              </Button>
            ) : (
              <Sparkles className="mx-2 size-4 shrink-0 text-primary" />
            )}
            <div className="min-w-0 flex-1">
              <SheetTitle className="truncate text-sm">
                {view === "history" ? "Conversations" : sessionId ? (session.data?.title ?? "App builder") : "App builder"}
              </SheetTitle>
              <SheetDescription id="assistant-desc" className="truncate text-xs">
                {view === "history" ? "Pick one to continue it." : "Everything it proposes is a changeset you review."}
              </SheetDescription>
            </div>
            {view === "chat" && session.data && <SessionActions session={session.data} onArchived={() => setSessionId(null)} />}
            <PanelButton label="Conversations" pressed={view === "history"} onClick={() => setView((v) => (v === "history" ? "chat" : "history"))}>
              <History className="size-4" />
            </PanelButton>
            <PanelButton
              label="New conversation"
              onClick={() => {
                setSessionId(null);
                setView("chat");
              }}
            >
              <Plus className="size-4" />
            </PanelButton>
            <PanelButton
              label="Open in a full page"
              onClick={() => {
                setOpen(false);
                void navigate({ to: "/app/builder/{-$session}", params: { session: sessionId ?? undefined } });
              }}
            >
              <Maximize2 className="size-4" />
            </PanelButton>
          </div>
        </SheetHeader>

        {view === "history" ? (
          <ConversationList
            activeId={sessionId}
            onOpen={(id) => {
              setSessionId(id);
              setView("chat");
            }}
          />
        ) : (
          <Conversation sessionId={sessionId} onSessionCreated={setSessionId} disabledReason={disabled} />
        )}
      </SheetContent>
    </Sheet>
  );
}

function PanelButton({ label, pressed, onClick, children }: { label: string; pressed?: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button variant="ghost" size="icon" className="size-8" aria-label={label} aria-pressed={pressed} onClick={onClick}>
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}
