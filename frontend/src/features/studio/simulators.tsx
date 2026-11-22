import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Loader2, Play } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { studioApi, studioKeys, type Simulation, type SimulationResult, type StudioSession } from "./api";
import { CallTable } from "./inspector";

const EVENTS = ["before_insert", "before_save", "validate", "after_save", "before_submit", "on_submit", "before_cancel", "on_cancel"];

type Kind = Simulation["kind"] | "code";

const KINDS: { value: Kind; label: string }[] = [
  { value: "event", label: "Document event (not saved)" },
  { value: "insert", label: "Save a new document" },
  { value: "update", label: "Change a document" },
  { value: "route", label: "Call a route" },
  { value: "job", label: "Run a job" },
  { value: "time", label: "Move the clock on" },
  { value: "code", label: "Run code as the plugin" },
];

function parse(text: string, what: string): unknown {
  if (!text.trim()) return {};
  try {
    return JSON.parse(text);
  } catch {
    throw new Error(`${what} isn't valid JSON`);
  }
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="grid gap-1">
      <Label className="text-xs">{label}</Label>
      {children}
    </div>
  );
}

export function Simulators({ session, info }: { session: string; info: StudioSession | undefined }) {
  const [kind, setKind] = useState<Kind>("event");
  const [doctype, setDoctype] = useState("");
  const [event, setEvent] = useState("before_save");
  const [name, setName] = useState("");
  const [json, setJson] = useState("{}");
  const [method, setMethod] = useState("POST");
  const [path, setPath] = useState("/");
  const [advance, setAdvance] = useState("1h");
  const [code, setCode] = useState('const rows = await ctx.docs.list("", { limit: 5 });\nreturn rows;');
  const [user, setUser] = useState("");
  const qc = useQueryClient();

  const run = useMutation({
    mutationFn: async (): Promise<SimulationResult & { truncated?: string }> => {
      if (kind === "code") return studioApi.run(session, code);
      const as = user.trim() ? { user: user.trim(), roles: [] } : undefined;
      const body = () => parse(json, "The JSON") as Record<string, unknown>;
      const sim: Simulation =
        kind === "event"
          ? { kind, doctype, event, doc: body(), as }
          : kind === "insert"
            ? { kind, doctype, doc: body(), as }
            : kind === "update"
              ? { kind, doctype, name, changes: body(), as }
              : kind === "route"
                ? { kind, method, path, body: body(), as }
                : kind === "job"
                  ? { kind, name, payload: body() }
                  : { kind, advance };
      return studioApi.simulate(session, sim);
    },
    onSettled: () => void qc.invalidateQueries({ queryKey: studioKeys.inspect(session) }),
  });

  const doctypes = info?.doctypes ?? [];
  const needsDoctype = kind === "event" || kind === "insert" || kind === "update";
  const jsonLabel = kind === "update" ? "Changes (JSON)" : kind === "route" ? "Body (JSON)" : kind === "job" ? "Payload (JSON)" : "Document (JSON)";

  return (
    <div className="grid gap-3 p-3 text-sm">
      <Field label="What happens">
        <Select value={kind} onValueChange={(v) => setKind(v as Kind)}>
          <SelectTrigger aria-label="What happens">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {KINDS.map((k) => (
              <SelectItem key={k.value} value={k.value}>
                {k.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>

      {needsDoctype && (
        <Field label="DocType">
          <Select value={doctype} onValueChange={setDoctype}>
            <SelectTrigger aria-label="DocType">
              <SelectValue placeholder="Choose a DocType" />
            </SelectTrigger>
            <SelectContent>
              {doctypes.map((d) => (
                <SelectItem key={d.name} value={d.name}>
                  {d.name} <span className="text-muted-foreground">({d.rows} rows)</span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
      {kind === "event" && (
        <Field label="Event">
          <Select value={event} onValueChange={setEvent}>
            <SelectTrigger aria-label="Event">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {EVENTS.map((e) => (
                <SelectItem key={e} value={e}>
                  {e}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
      {(kind === "update" || kind === "job") && (
        <Field label={kind === "job" ? "Job" : "Document id"}>
          <Input value={name} onChange={(e) => setName(e.target.value)} aria-label={kind === "job" ? "Job" : "Document id"} />
        </Field>
      )}
      {kind === "route" && (
        <div className="grid grid-cols-[6rem_1fr] gap-2">
          <Field label="Method">
            <Select value={method} onValueChange={setMethod}>
              <SelectTrigger aria-label="Method">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {["GET", "POST", "PUT", "PATCH", "DELETE"].map((m) => (
                  <SelectItem key={m} value={m}>
                    {m}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field label="Path (in the plugin's namespace)">
            <Input value={path} onChange={(e) => setPath(e.target.value)} aria-label="Path" />
          </Field>
        </div>
      )}
      {kind === "time" && (
        <Field label='How long ("30m", "2h", "1d")'>
          <Input value={advance} onChange={(e) => setAdvance(e.target.value)} aria-label="How long" />
        </Field>
      )}
      {kind !== "time" && kind !== "code" && (
        <Field label={jsonLabel}>
          <Textarea className="font-mono text-xs" rows={5} value={json} onChange={(e) => setJson(e.target.value)} aria-label={jsonLabel} />
        </Field>
      )}
      {kind === "code" && (
        <Field label="JavaScript, with ctx: it can do only what the plugin may">
          <Textarea className="font-mono text-xs" rows={7} value={code} onChange={(e) => setCode(e.target.value)} aria-label="Code" />
        </Field>
      )}
      {kind !== "time" && kind !== "job" && kind !== "code" && (
        <Field label="As (an email; Administrator when empty)">
          <Input value={user} onChange={(e) => setUser(e.target.value)} aria-label="As" />
        </Field>
      )}

      <div>
        <Button size="sm" onClick={() => run.mutate()} disabled={run.isPending || (needsDoctype && !doctype)}>
          {run.isPending ? <Loader2 className="size-4 animate-spin" /> : <Play className="size-4" />} Run
        </Button>
      </div>

      {run.error && <p className="text-destructive">{run.error.message}</p>}
      {run.data && (
        <div className="space-y-2" data-testid="simulation-result">
          {run.data.ok ? (
            <pre className="max-h-64 overflow-auto rounded-md bg-muted p-2 font-mono text-xs">
              {run.data.truncated ?? JSON.stringify(run.data.result, null, 2)}
            </pre>
          ) : (
            <p className="rounded-md bg-destructive/10 p-2 font-mono text-xs text-destructive">{run.data.error}</p>
          )}
          <CallTable calls={run.data.calls} />
        </div>
      )}
    </div>
  );
}
