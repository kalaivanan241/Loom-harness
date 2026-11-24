import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, CheckCircle2, Loader2, Plus, Send, Sparkles, Wrench, XCircle } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { Textarea } from "@/components/ui/textarea";
import { assistantApi, changesetKeys, type AgentEvent, type StoredMessage } from "@/lib/api/assistant";
import { errorMessage } from "@/lib/api/client";
import { appKeys, metaKeys } from "@/lib/api/keys";
import { cn } from "@/lib/utils";
import { useUi } from "@/stores/ui";
import { ChangesetCard } from "@/features/changeset/changeset-card";
import { Markdown } from "./markdown";

type Item =
  | { kind: "user"; text: string }
  | { kind: "assistant"; text: string }
  | { kind: "tool"; id: string; name: string; ok?: boolean; summary?: string }
  | { kind: "changeset"; name: string }
  | { kind: "error"; text: string };

const TOOL_LABELS: Record<string, string> = {
  list_doctypes: "Looked at existing DocTypes",
  get_doctype: "Read a DocType",
  propose_doctype: "Proposed a DocType",
  propose_field_change: "Proposed a field change",
  propose_permission: "Proposed permissions",
  propose_script: "Proposed a script with tests",
  propose_workspace: "Proposed the app workspace",
  propose_dashboard: "Proposed the dashboard",
  preview_changeset: "Previewed the changeset",
  validate_changeset: "Validated the changeset and ran its tests",
  run_script_tests: "Ran the script tests",
  get_sample_records: "Read sample records",
  create_sample_records: "Created sample records",
};

function summarize(name: string, input: unknown): string | undefined {
  const i = (input ?? {}) as Record<string, unknown>;
  const dt = i.doctype as Record<string, unknown> | string | undefined;
  if (typeof dt === "string") return dt;
  if (dt && typeof dt === "object" && typeof dt.name === "string") return dt.name;
  if (name === "propose_workspace") return ((i.app as Record<string, unknown>)?.title as string) ?? undefined;
  if (name === "propose_dashboard") return i.app as string;
  return undefined;
}

/** Turn a stored conversation into display items. */
function fromStored(messages: StoredMessage[]): Item[] {
  const items: Item[] = [];
  const tools = new Map<string, Extract<Item, { kind: "tool" }>>();
  let lastChangeset: string | null = null;
  for (const m of messages) {
    for (const b of m.content) {
      if (b.type === "text" && b.text.trim()) items.push({ kind: m.role, text: b.text });
      if (b.type === "tool_use") {
        const t: Extract<Item, { kind: "tool" }> = { kind: "tool", id: b.id, name: b.name, summary: summarize(b.name, b.input) };
        tools.set(b.id, t);
        items.push(t);
      }
      if (b.type === "tool_result") {
        const t = tools.get(b.tool_use_id);
        if (t) t.ok = !b.is_error;
        const cs = /"changeset":"([^"]+)"/.exec(b.content)?.[1];
        if (cs) lastChangeset = cs;
      }
    }
  }
  if (lastChangeset) items.push({ kind: "changeset", name: lastChangeset });
  return items;
}

export function AssistantPanel() {
  const open = useUi((s) => s.assistantOpen);
  const setOpen = useUi((s) => s.setAssistantOpen);
  const sessionId = useUi((s) => s.assistantSession);
  const setSessionId = useUi((s) => s.setAssistantSession);
  const status = useQuery({ queryKey: ["assistant-status"], queryFn: assistantApi.status, enabled: open, staleTime: 60_000 });
  const history = useQuery({
    queryKey: ["assistant-session", sessionId],
    queryFn: () => assistantApi.session(sessionId!),
    enabled: open && Boolean(sessionId),
    retry: false,
  });
  const [items, setItems] = useState<Item[]>([]);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const abort = useRef<AbortController | null>(null);

  useEffect(() => {
    if (history.data) setItems(fromStored(history.data.messages));
    if (history.error) setSessionId(null);
  }, [history.data, history.error, setSessionId]);

  useEffect(() => {
    scroller.current?.scrollTo({ top: scroller.current.scrollHeight });
  }, [items]);

  const qc = useQueryClient();

  function onEvent(e: AgentEvent) {
    // A tool changed the changeset: refresh its card.
    if (e.type === "tool_result") {
      const cs = (e.result as { changeset?: unknown } | null)?.changeset;
      if (typeof cs === "string") void qc.invalidateQueries({ queryKey: changesetKeys.one(cs) });
    }
    // Developer-mode auto-apply: refresh the card and the app list.
    if (e.type === "applied") {
      void qc.invalidateQueries({ queryKey: changesetKeys.one(e.changeset) });
      void qc.invalidateQueries({ queryKey: appKeys.apps });
      void qc.invalidateQueries({ queryKey: metaKeys.all });
    }
    setItems((prev) => {
      const next = [...prev];
      const last = next[next.length - 1];
      switch (e.type) {
        case "text":
          if (last?.kind === "assistant") next[next.length - 1] = { ...last, text: last.text + e.delta };
          else next.push({ kind: "assistant", text: e.delta });
          break;
        case "tool_call":
          next.push({ kind: "tool", id: e.id, name: e.name, summary: summarize(e.name, e.input) });
          break;
        case "tool_result": {
          const idx = next.findIndex((it) => it.kind === "tool" && it.id === e.id);
          if (idx >= 0) next[idx] = { ...(next[idx] as Extract<Item, { kind: "tool" }>), ok: e.ok };
          break;
        }
        case "changeset": {
          const without = next.filter((it) => !(it.kind === "changeset" && it.name === e.name));
          return [...without, { kind: "changeset", name: e.name }];
        }
        case "error":
          next.push({ kind: "error", text: e.message });
          break;
        default:
          break;
      }
      return next;
    });
  }

  async function send() {
    const text = input.trim();
    if (!text || busy) return;
    setBusy(true);
    setInput("");
    setItems((prev) => [...prev, { kind: "user", text }]);
    try {
      let id = sessionId;
      if (!id) {
        id = await assistantApi.createSession(text.slice(0, 80));
        setSessionId(id);
      }
      abort.current = new AbortController();
      await assistantApi.send(id, text, onEvent, abort.current.signal);
      // A changeset card should come after the final text.
      setItems((prev) => {
        const cs = prev.filter((it) => it.kind === "changeset");
        return cs.length ? [...prev.filter((it) => it.kind !== "changeset"), cs[cs.length - 1]!] : prev;
      });
    } catch (e) {
      if (!(e instanceof DOMException && e.name === "AbortError")) {
        setItems((prev) => [...prev, { kind: "error", text: errorMessage(e) }]);
      }
    } finally {
      setBusy(false);
      abort.current = null;
    }
  }

  const disabled = status.data && !status.data.enabled;

  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetContent className="flex w-full flex-col gap-0 p-0 sm:max-w-xl" aria-describedby="assistant-desc">
        <SheetHeader className="border-b">
          <div className="flex items-center gap-2 pr-8">
            <Sparkles className="size-4 text-primary" />
            <SheetTitle>App builder</SheetTitle>
            <Button
              variant="ghost"
              size="sm"
              className="ml-auto"
              onClick={() => {
                abort.current?.abort();
                setSessionId(null);
                setItems([]);
              }}
            >
              <Plus className="size-4" /> New
            </Button>
          </div>
          <SheetDescription id="assistant-desc">
            Describe the app you need. Everything is proposed as a changeset you review before it changes anything.
          </SheetDescription>
        </SheetHeader>

        <div ref={scroller} className="flex-1 space-y-3 overflow-y-auto px-4 py-4" aria-live="polite">
          {disabled && (
            <Alert>
              <AlertDescription>The assistant is not configured on this site: {status.data?.reason}</AlertDescription>
            </Alert>
          )}
          {items.length === 0 && !disabled && (
            <div className="space-y-2 py-6 text-center text-sm text-muted-foreground">
              <Bot className="mx-auto size-8" />
              <p>For example:</p>
              <button
                type="button"
                className="rounded-lg border px-3 py-2 text-left hover:bg-muted"
                onClick={() =>
                  setInput(
                    "I run a small gym. Track members, membership plans and monthly payments. Members can have one active plan. Show a dashboard of active members and revenue this month.",
                  )
                }
              >
                “I run a small gym. Track members, membership plans and monthly payments…”
              </button>
            </div>
          )}
          {items.map((it, i) => {
            switch (it.kind) {
              case "user":
                return (
                  <div key={i} className="ml-8 rounded-2xl rounded-br-sm bg-primary px-3 py-2 text-sm whitespace-pre-wrap text-primary-foreground">
                    {it.text}
                  </div>
                );
              case "assistant":
                return (
                  <div key={i} className="mr-4 text-sm" data-testid="assistant-text">
                    <Markdown text={it.text} />
                  </div>
                );
              case "tool":
                return (
                  <div key={i} className="flex items-center gap-2 text-xs text-muted-foreground" data-testid="tool-step">
                    {it.ok === undefined ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : it.ok ? (
                      <CheckCircle2 className="size-3.5 text-emerald-600" />
                    ) : (
                      <XCircle className="size-3.5 text-destructive" />
                    )}
                    <Wrench className="size-3" aria-hidden />
                    <span>
                      {TOOL_LABELS[it.name] ?? it.name}
                      {it.summary ? `: ${it.summary}` : ""}
                      {it.ok === false && " (failed, the assistant will correct it)"}
                    </span>
                  </div>
                );
              case "changeset":
                return (
                  <ChangesetCard
                    key={`cs-${it.name}`}
                    name={it.name}
                    compact
                    onDrafted={(draft) => setItems((prev) => [...prev.filter((x) => x.kind !== "changeset"), { kind: "changeset", name: draft }])}
                  />
                );
              case "error":
                return (
                  <Alert key={i} variant="destructive">
                    <AlertDescription>{it.text}</AlertDescription>
                  </Alert>
                );
            }
          })}
          {busy && (
            <p className="flex items-center gap-2 text-xs text-muted-foreground">
              <Loader2 className="size-3.5 animate-spin" /> Working…
            </p>
          )}
        </div>

        <form
          className="flex items-end gap-2 border-t p-3"
          onSubmit={(e) => {
            e.preventDefault();
            void send();
          }}
        >
          <Textarea
            aria-label="Message"
            rows={2}
            className={cn("max-h-40 min-h-10 resize-none")}
            placeholder={disabled ? "The assistant is off" : "Describe what you need…"}
            disabled={Boolean(disabled)}
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void send();
              }
            }}
          />
          <Button type="submit" size="icon" disabled={busy || !input.trim() || Boolean(disabled)} aria-label="Send">
            {busy ? <Loader2 className="size-4 animate-spin" /> : <Send className="size-4" />}
          </Button>
        </form>
      </SheetContent>
    </Sheet>
  );
}
