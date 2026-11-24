import type { AgentEvent, StoredMessage } from "@/lib/api/assistant";

/** A tool the assistant used. `ok` is unset while it runs. */
export interface Step {
  id: string;
  name: string;
  summary?: string;
  ok?: boolean;
}

export type Part = { kind: "text"; text: string } | { kind: "steps"; steps: Step[] };

/** One exchange: what the person asked, and everything the assistant did
 * and said in reply, with the changesets it proposed or changed. */
export interface Turn {
  ask: { text: string; created?: string } | null;
  parts: Part[];
  changesets: string[];
  error?: string;
}

export const TOOL_LABELS: Record<string, string> = {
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

export function summarize(name: string, input: unknown): string | undefined {
  const i = (input ?? {}) as Record<string, unknown>;
  const dt = i.doctype as Record<string, unknown> | string | undefined;
  if (typeof dt === "string") return dt;
  if (dt && typeof dt === "object" && typeof dt.name === "string") return dt.name;
  if (name === "propose_workspace") return ((i.app as Record<string, unknown>)?.title as string) ?? undefined;
  if (name === "propose_dashboard") return i.app as string;
  return undefined;
}

/** Changeset names a tool result mentions. */
function changesetsIn(result: string): string[] {
  return [...result.matchAll(/"changeset":\s*"([^"]+)"/g)].map((m) => m[1]!);
}

/** Group a conversation's messages into turns. A person's message starts
 * one; tool results belong to the turn whose tools they answer. */
export function buildTurns(messages: StoredMessage[]): Turn[] {
  const turns: Turn[] = [];
  const steps = new Map<string, Step>();
  const current = (): Turn => {
    if (turns.length === 0) turns.push({ ask: null, parts: [], changesets: [] });
    return turns[turns.length - 1]!;
  };
  for (const m of messages) {
    if (m.role === "user") {
      const text = m.content
        .filter((b) => b.type === "text")
        .map((b) => (b as { text: string }).text)
        .join("\n")
        .trim();
      if (text) turns.push({ ask: { text, created: m.created }, parts: [], changesets: [] });
      for (const b of m.content) {
        if (b.type !== "tool_result") continue;
        const step = steps.get(b.tool_use_id);
        if (step) step.ok = !b.is_error;
        const turn = current();
        for (const cs of changesetsIn(b.content)) if (!turn.changesets.includes(cs)) turn.changesets.push(cs);
      }
      continue;
    }
    const turn = current();
    for (const b of m.content) {
      if (b.type === "text" && b.text.trim()) {
        const last = turn.parts[turn.parts.length - 1];
        if (last?.kind === "text") last.text += b.text;
        else turn.parts.push({ kind: "text", text: b.text });
      }
      if (b.type === "tool_use") {
        const step: Step = { id: b.id, name: b.name, summary: summarize(b.name, b.input) };
        steps.set(b.id, step);
        const last = turn.parts[turn.parts.length - 1];
        if (last?.kind === "steps") last.steps.push(step);
        else turn.parts.push({ kind: "steps", steps: [step] });
      }
    }
  }
  return turns;
}

/** Add a streamed event to the messages of the turn in progress, in the
 * stored shape, so one renderer draws both. Returns new messages. */
export function applyEvent(messages: StoredMessage[], e: AgentEvent): StoredMessage[] {
  const next = [...messages];
  const last = next[next.length - 1];
  switch (e.type) {
    case "text":
      if (last?.role === "assistant") {
        const blocks = [...last.content];
        const tail = blocks[blocks.length - 1];
        if (tail?.type === "text") blocks[blocks.length - 1] = { type: "text", text: tail.text + e.delta };
        else blocks.push({ type: "text", text: e.delta });
        next[next.length - 1] = { ...last, content: blocks };
      } else next.push({ role: "assistant", content: [{ type: "text", text: e.delta }] });
      return next;
    case "tool_call": {
      const block = { type: "tool_use" as const, id: e.id, name: e.name, input: e.input };
      if (last?.role === "assistant") next[next.length - 1] = { ...last, content: [...last.content, block] };
      else next.push({ role: "assistant", content: [block] });
      return next;
    }
    case "tool_result": {
      const block = { type: "tool_result" as const, tool_use_id: e.id, content: JSON.stringify(e.result ?? null), is_error: !e.ok };
      if (last?.role === "user" && last.content.every((b) => b.type === "tool_result"))
        next[next.length - 1] = { ...last, content: [...last.content, block] };
      else next.push({ role: "user", content: [block] });
      return next;
    }
    default:
      return messages;
  }
}

/** "Today", "Yesterday", or the date, for a day separator. */
export function dayLabel(timestamp: string | undefined, now = new Date()): string | null {
  const d = parseTime(timestamp);
  if (!d) return null;
  const day = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const days = Math.round((day(now) - day(d)) / 86_400_000);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  return d.toLocaleDateString(undefined, { weekday: days < 7 ? "long" : undefined, day: "numeric", month: "long", year: d.getFullYear() === now.getFullYear() ? undefined : "numeric" });
}

/** Server timestamps are UTC without a zone. */
export function parseTime(timestamp: string | undefined | null): Date | null {
  if (!timestamp) return null;
  const d = new Date(/Z|[+-]\d\d:?\d\d$/.test(timestamp) ? timestamp : timestamp.replace(" ", "T") + "Z");
  return Number.isNaN(d.getTime()) ? null : d;
}

export type Period = "Today" | "Yesterday" | "Previous 7 days" | "Previous 30 days" | "Older";

/** Which list section a conversation last active at `timestamp` is in. */
export function period(timestamp: string, now = new Date()): Period {
  const label = dayLabel(timestamp, now);
  if (label === "Today" || label === "Yesterday") return label;
  const d = parseTime(timestamp);
  const days = d ? (now.getTime() - d.getTime()) / 86_400_000 : Infinity;
  if (days < 7) return "Previous 7 days";
  if (days < 30) return "Previous 30 days";
  return "Older";
}
