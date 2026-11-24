import { Fragment, useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, ChevronDown, ChevronRight, FileDiff, Loader2, Send, Sparkles, Wrench, XCircle } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";
import {
  assistantApi,
  assistantKeys,
  changesetApi,
  changesetKeys,
  type AgentEvent,
  type ChangesetView,
  type SessionDetail,
  type StoredMessage,
} from "@/lib/api/assistant";
import { errorMessage } from "@/lib/api/client";
import { appKeys, metaKeys } from "@/lib/api/keys";
import { cn } from "@/lib/utils";
import { useSession } from "@/stores/session";
import { ChangesetCard, STATUS_STYLE } from "@/features/changeset/changeset-card";
import { Markdown } from "./markdown";
import { applyEvent, buildTurns, dayLabel, parseTime, TOOL_LABELS, type Step, type Turn } from "./turns";

const EXAMPLES = [
  "I run a small gym. Track members, membership plans and monthly payments. Members can have one active plan. Show a dashboard of active members and revenue this month.",
  "Track my bakery's ingredients, suppliers and stock, and warn me when an ingredient runs low.",
  "A help desk: customers raise tickets, staff are assigned and reply, and tickets have a priority and a status.",
];

/** What is being sent now: the message and the events streamed back, in
 * the stored shape, plus an error that stopped it. */
interface Live {
  session: string;
  /** How many stored messages there were when it was sent: the server
   * stores the new ones as they come, and they're shown from here. */
  base: number;
  messages: StoredMessage[];
  error?: string;
}

/** A conversation with the App builder: its turns, the changesets it
 * proposed where it proposed them, and the box to write in. Used by the
 * panel and the App builder page. */
export function Conversation({
  sessionId,
  onSessionCreated,
  disabledReason,
  className,
}: {
  sessionId: string | null;
  /** A first message started a conversation. */
  onSessionCreated: (id: string) => void;
  /** Why the assistant can't answer (it's off), if it can't. */
  disabledReason?: string | null;
  className?: string;
}) {
  const qc = useQueryClient();
  const { user } = useSession();
  const [live, setLive] = useState<Live | null>(null);
  const [input, setInput] = useState("");
  const [sendError, setSendError] = useState<string | null>(null);
  const sending = live !== null && live.session === (sessionId ?? live.session);

  const detail = useQuery({
    queryKey: assistantKeys.session(sessionId ?? ""),
    queryFn: () => assistantApi.session(sessionId!),
    enabled: Boolean(sessionId),
    retry: false,
    // Working on a message sent from elsewhere (or before a reload): follow it.
    refetchInterval: (q) => (q.state.data?.working && !sending ? 2000 : false),
  });
  const session = detail.data;
  const readOnly = Boolean(session && user && session.owner !== user);
  const working = sending || Boolean(session?.working);

  const stored = session?.messages ?? [];
  const messages = sending ? [...stored.slice(0, live!.base), ...live!.messages] : stored;
  const turns = buildTurns(messages);
  const statuses = new Map(session?.changesets.map((c) => [c.name, c] as const));
  const mentioned = turns.flatMap((t) => t.changesets);
  // Changesets no message mentions (drafted again from the review card).
  const unmentioned = (session?.changesets ?? []).map((c) => c.name).filter((n) => !mentioned.includes(n));
  const allChangesets = [...mentioned, ...unmentioned];
  const latest = allChangesets[allChangesets.length - 1];
  const error = live?.error ?? (!working ? session?.last_error : null);

  // Follow the conversation as it grows, unless the person scrolled up.
  const scroller = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  const size = messages.length + (messages[messages.length - 1]?.content.length ?? 0) + (working ? 1 : 0);
  useEffect(() => {
    const el = scroller.current;
    if (el && pinned.current) el.scrollTo({ top: el.scrollHeight });
  }, [size, sessionId, detail.isSuccess]);
  useEffect(() => {
    pinned.current = true;
  }, [sessionId]);

  function onEvent(id: string, e: AgentEvent) {
    // A tool changed a changeset: refresh it.
    if (e.type === "tool_result") {
      const cs = (e.result as { changeset?: unknown } | null)?.changeset;
      if (typeof cs === "string") void qc.invalidateQueries({ queryKey: changesetKeys.one(cs) });
    }
    // Developer-mode auto-apply: refresh the changeset and the apps.
    if (e.type === "applied") {
      void qc.invalidateQueries({ queryKey: changesetKeys.one(e.changeset) });
      void qc.invalidateQueries({ queryKey: appKeys.apps });
      void qc.invalidateQueries({ queryKey: metaKeys.all });
    }
    setLive((l) => {
      if (!l || l.session !== id) return l;
      if (e.type === "error") return { ...l, error: e.message };
      return { ...l, messages: applyEvent(l.messages, e) };
    });
  }

  async function send(text: string) {
    text = text.trim();
    if (!text || working || readOnly) return;
    setSendError(null);
    setInput("");
    let id = sessionId;
    try {
      if (!id) {
        id = await assistantApi.createSession();
        onSessionCreated(id);
      }
      const sid = id;
      pinned.current = true;
      const base = sid === sessionId ? (qc.getQueryData<SessionDetail>(assistantKeys.session(sid))?.messages.length ?? 0) : 0;
      setLive({ session: sid, base, messages: [{ role: "user", content: [{ type: "text", text }], created: new Date().toISOString() }] });
      await assistantApi.send(sid, text, (e) => onEvent(sid, e));
    } catch (e) {
      // Not sent (busy, off, offline): keep what they wrote.
      setSendError(errorMessage(e));
      setInput(text);
    } finally {
      if (id) {
        await qc.refetchQueries({ queryKey: assistantKeys.session(id) });
        void qc.invalidateQueries({ queryKey: assistantKeys.sessions });
      }
      setLive((l) => (l?.session === id ? null : l));
    }
  }

  return (
    <div className={cn("flex min-h-0 flex-1 flex-col", className)}>
      <div
        ref={scroller}
        className="min-h-0 flex-1 overflow-y-auto"
        aria-live="polite"
        onScroll={(e) => {
          const el = e.currentTarget;
          pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
        }}
      >
        <div className="mx-auto w-full max-w-3xl space-y-5 px-4 py-4">
          {disabledReason && (
            <Alert>
              <AlertDescription>The assistant is not configured on this site: {disabledReason}</AlertDescription>
            </Alert>
          )}
          {detail.isLoading && (
            <div className="space-y-3">
              <Skeleton className="ml-auto h-10 w-2/3" />
              <Skeleton className="h-20 w-full" />
            </div>
          )}
          {detail.error && (
            <Alert variant="destructive">
              <AlertDescription>{errorMessage(detail.error)}</AlertDescription>
            </Alert>
          )}
          {turns.length === 0 && !detail.isLoading && !disabledReason && <Welcome onPick={(t) => setInput(t)} />}
          {turns.map((turn, i) => {
            const day = dayLabel(turn.ask?.created);
            const prevDay = i > 0 ? dayLabel(turns[i - 1]!.ask?.created) : null;
            const last = i === turns.length - 1;
            return (
              <Fragment key={i}>
                {day && day !== prevDay && <DaySeparator label={day} />}
                <TurnView
                  turn={turn}
                  live={last && working}
                  statuses={statuses}
                  expanded={latest}
                  onDrafted={() => void qc.invalidateQueries({ queryKey: assistantKeys.session(sessionId ?? "") })}
                />
              </Fragment>
            );
          })}
          {unmentioned.map((name) => (
            <ChangesetRow
              key={name}
              name={name}
              known={statuses.get(name)}
              defaultOpen={name === latest}
              onDrafted={() => void qc.invalidateQueries({ queryKey: assistantKeys.session(sessionId ?? "") })}
            />
          ))}
          {working && (
            <p className="flex items-center gap-2 text-xs text-muted-foreground" data-testid="working">
              <Loader2 className="size-3.5 animate-spin" />
              {sending ? "Working…" : "Working on the last message. It carries on if you close this."}
            </p>
          )}
          {error && (
            <Alert variant="destructive" data-testid="conversation-error">
              <AlertTriangle className="size-4" />
              <AlertDescription>Stopped: {error}</AlertDescription>
            </Alert>
          )}
        </div>
      </div>

      {readOnly ? (
        <p className="border-t px-4 py-3 text-center text-xs text-muted-foreground">
          You're reading {session!.owner}'s conversation. Only they can continue it.
        </p>
      ) : (
        <Composer
          value={input}
          onChange={setInput}
          onSend={() => void send(input)}
          busy={working}
          disabled={Boolean(disabledReason)}
          error={sendError}
        />
      )}
    </div>
  );
}

function Welcome({ onPick }: { onPick: (text: string) => void }) {
  return (
    <div className="flex flex-col items-center gap-3 py-8 text-center">
      <span className="flex size-10 items-center justify-center rounded-full bg-primary/10 text-primary">
        <Sparkles className="size-5" />
      </span>
      <div>
        <p className="font-medium">What should we build?</p>
        <p className="text-sm text-muted-foreground">Describe it in your own words. Every change comes back as a changeset for you to review.</p>
      </div>
      <div className="flex w-full flex-col gap-2">
        {EXAMPLES.map((t) => (
          <button key={t} type="button" className="rounded-lg border px-3 py-2 text-left text-sm hover:bg-muted" onClick={() => onPick(t)}>
            “{t.length > 90 ? `${t.slice(0, t.lastIndexOf(" ", 90))}…` : t}”
          </button>
        ))}
      </div>
    </div>
  );
}

function DaySeparator({ label }: { label: string }) {
  return (
    <div className="flex items-center gap-3 text-[11px] font-medium text-muted-foreground" role="separator">
      <span className="h-px flex-1 bg-border" />
      {label}
      <span className="h-px flex-1 bg-border" />
    </div>
  );
}

function TurnView({
  turn,
  live,
  statuses,
  expanded,
  onDrafted,
}: {
  turn: Turn;
  live: boolean;
  statuses: Map<string, { title: string; status: ChangesetView["status"] }>;
  expanded: string | undefined;
  onDrafted: () => void;
}) {
  const time = parseTime(turn.ask?.created);
  return (
    <div className="space-y-3" data-testid="turn">
      {turn.ask && (
        <div className="flex flex-col items-end gap-1">
          <div className="ml-8 rounded-2xl rounded-br-sm bg-primary px-3 py-2 text-sm whitespace-pre-wrap text-primary-foreground">{turn.ask.text}</div>
          {time && (
            <time className="text-[11px] text-muted-foreground tabular-nums" dateTime={time.toISOString()} title={time.toLocaleString()}>
              {time.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}
            </time>
          )}
        </div>
      )}
      {turn.parts.map((p, i) =>
        p.kind === "text" ? (
          <div key={i} className="mr-4 text-sm" data-testid="assistant-text">
            <Markdown text={p.text} />
          </div>
        ) : (
          <Steps key={i} steps={p.steps} live={live && i === turn.parts.length - 1} />
        ),
      )}
      {turn.changesets.map((name) => (
        <ChangesetRow key={name} name={name} known={statuses.get(name)} defaultOpen={name === expanded} onDrafted={onDrafted} />
      ))}
    </div>
  );
}

/** The tools a reply used. While it works each one shows; once it's done
 * they fold into one line, opened on demand. */
function Steps({ steps, live }: { steps: Step[]; live: boolean }) {
  const [open, setOpen] = useState(false);
  const failed = steps.filter((s) => s.ok === false).length;
  const list = (
    <ul className="space-y-1 border-l pl-3">
      {steps.map((s) => (
        <li key={s.id} className="flex items-center gap-2 text-xs text-muted-foreground" data-testid="tool-step">
          {s.ok === undefined ? (
            <Loader2 className="size-3.5 shrink-0 animate-spin" />
          ) : s.ok ? (
            <CheckCircle2 className="size-3.5 shrink-0 text-emerald-600" />
          ) : (
            <XCircle className="size-3.5 shrink-0 text-destructive" />
          )}
          <span>
            {TOOL_LABELS[s.name] ?? s.name}
            {s.summary ? `: ${s.summary}` : ""}
            {s.ok === false && " (failed; the assistant corrected it)"}
          </span>
        </li>
      ))}
    </ul>
  );
  if (live) return list;
  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <CollapsibleTrigger className="flex items-center gap-1.5 rounded text-xs text-muted-foreground hover:text-foreground">
        {open ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
        <Wrench className="size-3" aria-hidden />
        {steps.length === 1 ? "1 step" : `${steps.length} steps`}
        {failed > 0 && <span>· {failed} corrected</span>}
      </CollapsibleTrigger>
      <CollapsibleContent className="pt-2">{list}</CollapsibleContent>
    </Collapsible>
  );
}

/** A changeset where the conversation proposed it: one line with its
 * status now, opened into the full review card. */
function ChangesetRow({
  name,
  known,
  defaultOpen,
  onDrafted,
}: {
  name: string;
  known: { title: string; status: ChangesetView["status"] } | undefined;
  defaultOpen: boolean;
  onDrafted: () => void;
}) {
  // The review card keeps this up to date once it has loaded.
  const card = useQuery({ queryKey: changesetKeys.one(name), queryFn: () => changesetApi.get(name), enabled: false });
  const status = card.data?.status ?? known?.status;
  const title = card.data?.title ?? known?.title;
  // Open the one that needs a decision.
  const [open, setOpen] = useState(defaultOpen && (status === undefined || status === "Draft" || status === "Approved"));
  const opened = useRef<HTMLDivElement>(null);
  const clicked = useRef(false);
  useEffect(() => {
    // Opened by a click: bring the card into view.
    if (open && clicked.current) opened.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [open]);
  if (open)
    return (
      <div ref={opened} className="scroll-mb-4">
        <ChangesetCard name={name} compact onCollapse={() => setOpen(false)} onDrafted={onDrafted} />
      </div>
    );
  return (
    <button
      type="button"
      onClick={() => {
        clicked.current = true;
        setOpen(true);
      }}
      className="flex w-full items-center gap-2 rounded-lg border bg-card px-3 py-2 text-left text-sm hover:bg-muted/50"
      data-testid="changeset-row"
    >
      <FileDiff className="size-4 shrink-0 text-muted-foreground" />
      <span className="shrink-0 font-medium tabular-nums">{name}</span>
      <span className="min-w-0 flex-1 truncate text-muted-foreground">{title}</span>
      {status && (
        <Badge variant="secondary" className={cn("shrink-0", STATUS_STYLE[status])}>
          {status}
        </Badge>
      )}
      <ChevronDown className="size-4 shrink-0 text-muted-foreground" />
    </button>
  );
}

function Composer({
  value,
  onChange,
  onSend,
  busy,
  disabled,
  error,
}: {
  value: string;
  onChange: (v: string) => void;
  onSend: () => void;
  busy: boolean;
  disabled: boolean;
  error: string | null;
}) {
  return (
    <form
      className="border-t bg-background p-3"
      onSubmit={(e) => {
        e.preventDefault();
        onSend();
      }}
    >
      <div className="mx-auto w-full max-w-3xl">
        {error && <p className="pb-2 text-xs text-destructive">{error}</p>}
        <div className="flex items-end gap-2">
          <Textarea
            aria-label="Message"
            rows={2}
            className="max-h-48 min-h-10 resize-none field-sizing-content"
            placeholder={disabled ? "The assistant is off" : busy ? "Working on the last message…" : "Describe what you need…"}
            disabled={disabled}
            value={value}
            onChange={(e) => onChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                onSend();
              }
            }}
          />
          <Button type="submit" size="icon" disabled={busy || !value.trim() || disabled} aria-label="Send">
            {busy ? <Loader2 className="size-4 animate-spin" /> : <Send className="size-4" />}
          </Button>
        </div>
        <p className="hidden pt-1.5 text-[11px] text-muted-foreground sm:block">Enter sends · Shift+Enter for a new line</p>
      </div>
    </form>
  );
}
