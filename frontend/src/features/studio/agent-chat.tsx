import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Bot, CheckCircle2, Loader2, Send, Wrench, XCircle } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { Markdown } from "@/features/assistant/markdown";
import type { AgentEvent, StoredMessage } from "@/lib/api/assistant";
import { errorMessage } from "@/lib/api/client";
import { studioApi, studioKeys } from "./api";

type Item =
  | { kind: "user" | "assistant"; text: string }
  | { kind: "tool"; id: string; name: string; detail?: string; ok?: boolean }
  | { kind: "proposed"; changeset: string; summary: string }
  | { kind: "error"; text: string };

const LABELS: Record<string, string> = {
  list_files: "Listed the files",
  read_file: "Read",
  write_file: "Wrote",
  edit_file: "Edited",
  delete_file: "Deleted",
  list_doctypes: "Looked at the site's DocTypes",
  get_doctype: "Read DocType",
  sdk_reference: "Looked up the SDK",
  example_plugin: "Read an example plugin",
  build: "Built the plugin",
  load: "Loaded it into the sandbox",
  run_tests: "Ran the tests",
  inspect: "Inspected the plugin",
  simulate: "Simulated",
  run_code: "Ran code as the plugin",
  propose_changeset: "Proposed a changeset",
};

/** Tools whose results change what the workbench shows. */
const CHANGES: Record<string, (id: string) => readonly unknown[]> = {
  write_file: studioKeys.files,
  edit_file: studioKeys.files,
  delete_file: studioKeys.files,
  load: studioKeys.inspect,
  run_tests: studioKeys.inspect,
  simulate: studioKeys.inspect,
  run_code: studioKeys.inspect,
};

function detail(name: string, input: unknown): string | undefined {
  const i = (input ?? {}) as Record<string, unknown>;
  if (typeof i.path === "string") return i.path;
  if (name === "get_doctype" && typeof i.name === "string") return i.name;
  if (name === "simulate" && typeof i.kind === "string") return i.kind;
  if (name === "sdk_reference" && typeof i.topic === "string") return i.topic;
  return undefined;
}

function proposedFrom(result: unknown): Extract<Item, { kind: "proposed" }> | null {
  const r = result as { changeset?: unknown; untrusted_dry_run?: { summary?: string } } | null;
  return typeof r?.changeset === "string"
    ? { kind: "proposed", changeset: r.changeset, summary: r.untrusted_dry_run?.summary ?? "" }
    : null;
}

function fromStored(messages: StoredMessage[]): Item[] {
  const items: Item[] = [];
  const tools = new Map<string, Extract<Item, { kind: "tool" }>>();
  for (const m of messages) {
    for (const b of m.content) {
      if (b.type === "text" && b.text.trim()) items.push({ kind: m.role, text: b.text });
      if (b.type === "tool_use") {
        const t: Extract<Item, { kind: "tool" }> = { kind: "tool", id: b.id, name: b.name, detail: detail(b.name, b.input) };
        tools.set(b.id, t);
        items.push(t);
      }
      if (b.type === "tool_result") {
        const t = tools.get(b.tool_use_id);
        if (t) {
          t.ok = !b.is_error;
          if (t.name === "propose_changeset" && t.ok) {
            try {
              const p = proposedFrom(JSON.parse(b.content));
              if (p) items.push(p);
            } catch {
              // truncated
            }
          }
        }
      }
    }
  }
  return items;
}

export function AgentChat({ session, enabled }: { session: string; enabled: boolean }) {
  const history = useQuery({ queryKey: studioKeys.messages(session), queryFn: () => studioApi.messages(session) });
  const [items, setItems] = useState<Item[]>([]);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const qc = useQueryClient();

  useEffect(() => {
    if (history.data && !busy) setItems(fromStored(history.data));
    // Only when the stored conversation (re)loads, not mid-message.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [history.data]);
  useEffect(() => {
    scroller.current?.scrollTo({ top: scroller.current.scrollHeight });
  }, [items]);

  function onEvent(e: AgentEvent) {
    if (e.type === "tool_result") {
      const key = CHANGES[e.name];
      if (key) void qc.invalidateQueries({ queryKey: key(session) });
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
          next.push({ kind: "tool", id: e.id, name: e.name, detail: detail(e.name, e.input) });
          break;
        case "tool_result": {
          const idx = next.findIndex((it) => it.kind === "tool" && it.id === e.id);
          if (idx >= 0) next[idx] = { ...(next[idx] as Extract<Item, { kind: "tool" }>), ok: e.ok };
          const p = e.name === "propose_changeset" && e.ok ? proposedFrom(e.result) : null;
          if (p) next.push(p);
          break;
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
      await studioApi.send(session, text, onEvent);
    } catch (e) {
      setItems((prev) => [...prev, { kind: "error", text: errorMessage(e) }]);
    } finally {
      setBusy(false);
      void qc.invalidateQueries({ queryKey: studioKeys.messages(session) });
      void qc.invalidateQueries({ queryKey: studioKeys.files(session) });
      void qc.invalidateQueries({ queryKey: studioKeys.inspect(session) });
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div ref={scroller} className="flex-1 space-y-3 overflow-y-auto p-3" aria-live="polite" data-testid="agent-chat">
        {!enabled && (
          <Alert>
            <AlertDescription>The assistant isn't configured on this site, so the builder can't help; you can still write the plugin yourself.</AlertDescription>
          </Alert>
        )}
        {items.length === 0 && enabled && (
          <div className="space-y-2 py-6 text-center text-sm text-muted-foreground">
            <Bot className="mx-auto size-8" />
            <p>Describe the plugin. It's written, built and tested here, and proposed as a changeset for you to approve.</p>
            <button
              type="button"
              className="rounded-lg border px-3 py-2 text-left hover:bg-muted"
              onClick={() => setInput("Every morning, email customers whose invoices are overdue, once a day, and keep a record of each reminder.")}
            >
              “Every morning, email customers whose invoices are overdue…”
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
                <div key={i} className="mr-4 text-sm" data-testid="agent-text">
                  <Markdown text={it.text} />
                </div>
              );
            case "tool":
              return (
                <div key={i} className="flex items-center gap-2 text-xs text-muted-foreground" data-testid="agent-step">
                  {it.ok === undefined ? (
                    <Loader2 className="size-3.5 animate-spin" />
                  ) : it.ok ? (
                    <CheckCircle2 className="size-3.5 text-emerald-600" />
                  ) : (
                    <XCircle className="size-3.5 text-destructive" />
                  )}
                  <Wrench className="size-3" aria-hidden />
                  <span>
                    {LABELS[it.name] ?? it.name}
                    {it.detail ? ` ${it.detail}` : ""}
                  </span>
                </div>
              );
            case "proposed":
              return (
                <div key={i} className="rounded-md border p-3 text-sm" data-testid="agent-proposal">
                  <p className="font-medium">Proposed for your approval</p>
                  {it.summary && <p className="text-xs text-muted-foreground">A week's dry run: {it.summary}</p>}
                  <Link to="/app/Changeset/$name" params={{ name: it.changeset }} className="text-xs text-primary hover:underline">
                    Review changeset {it.changeset}
                  </Link>
                </div>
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
        className="flex items-end gap-2 border-t p-2"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <Textarea
          aria-label="Message to the builder"
          rows={2}
          className="max-h-40 min-h-10 resize-none"
          placeholder={enabled ? "Describe the plugin, or what to change…" : "The builder is off"}
          disabled={!enabled}
          value={input}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <Button type="submit" size="icon" disabled={busy || !input.trim() || !enabled} aria-label="Send">
          {busy ? <Loader2 className="size-4 animate-spin" /> : <Send className="size-4" />}
        </Button>
      </form>
    </div>
  );
}
