import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRightLeft, CheckCircle2, MessageSquare, Pencil, Plus, Trash2, XCircle, Copy } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { errorMessage } from "@/lib/api/client";
import { docKeys } from "@/lib/api/keys";
import { api } from "@/lib/api/resource";
import type { ActivityEntry } from "@/lib/api/types";
import { formatValue, relativeTime } from "@/lib/meta/format";
import { toast } from "sonner";

const ICONS: Record<string, { icon: typeof Plus; className: string }> = {
  Created: { icon: Plus, className: "text-emerald-600" },
  Updated: { icon: Pencil, className: "text-blue-600" },
  Submitted: { icon: CheckCircle2, className: "text-blue-700" },
  Cancelled: { icon: XCircle, className: "text-red-600" },
  Amended: { icon: Copy, className: "text-violet-600" },
  Deleted: { icon: Trash2, className: "text-red-600" },
  Commented: { icon: MessageSquare, className: "text-muted-foreground" },
  Workflow: { icon: ArrowRightLeft, className: "text-amber-600" },
};

/** "approved", "sent for review": a workflow entry's verb. */
function verb(entry: ActivityEntry): string {
  if (entry.action === "Workflow" && typeof entry.data.action === "string") return entry.data.action.toLowerCase();
  return entry.action.toLowerCase();
}

function describe(entry: ActivityEntry): React.ReactNode {
  if (entry.action === "Commented") return <p className="whitespace-pre-wrap">{String(entry.data.comment ?? "")}</p>;
  if (entry.action === "Workflow") {
    return (
      <div className="space-y-1" data-testid="workflow-entry">
        <p className="text-muted-foreground">
          {String(entry.data.from ?? "")} → <span className="font-medium text-foreground">{String(entry.data.to ?? "")}</span>
        </p>
        {typeof entry.data.comment === "string" && entry.data.comment && (
          <p className="whitespace-pre-wrap rounded-md bg-muted px-2 py-1">{entry.data.comment}</p>
        )}
      </div>
    );
  }
  const changed = entry.data.changed;
  if (entry.action === "Updated" && Array.isArray(changed) && changed.length > 0) {
    return (
      <ul className="space-y-0.5 text-muted-foreground">
        {(changed as Array<{ field: string; from: unknown; to: unknown }>)
          .filter((c) => !["modified", "modified_by"].includes(c.field))
          .slice(0, 8)
          .map((c) => (
            <li key={c.field}>
              <span className="font-medium text-foreground">{c.field}</span>: {formatValue(c.from)} → {formatValue(c.to)}
            </li>
          ))}
      </ul>
    );
  }
  return null;
}

export function ActivityTimeline({ doctype, name }: { doctype: string; name: string }) {
  const qc = useQueryClient();
  const [text, setText] = useState("");
  const { data = [], isPending } = useQuery({
    queryKey: docKeys.activity(doctype, name),
    queryFn: () => api.activity(doctype, name),
  });
  const comment = useMutation({
    mutationFn: (content: string) => api.comment(doctype, name, content),
    onSuccess: () => {
      setText("");
      return qc.invalidateQueries({ queryKey: docKeys.activity(doctype, name) });
    },
    onError: (e) => toast.error(errorMessage(e)),
  });

  return (
    <section className="space-y-3 border-t pt-4" aria-label="Activity">
      <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">Activity</h3>
      <div className="flex items-start gap-2">
        <Textarea
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder="Add a comment…"
          rows={2}
          aria-label="Comment"
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === "Enter" && text.trim()) comment.mutate(text.trim());
          }}
        />
        <Button type="button" size="sm" disabled={!text.trim() || comment.isPending} onClick={() => comment.mutate(text.trim())}>
          Comment
        </Button>
      </div>
      {isPending ? (
        <p className="text-sm text-muted-foreground">Loading…</p>
      ) : data.length === 0 ? (
        <p className="text-sm text-muted-foreground">No activity yet</p>
      ) : (
        <ol className="space-y-3">
          {data.map((e) => {
            const cfg = ICONS[e.action] ?? ICONS.Updated!;
            const Icon = cfg.icon;
            return (
              <li key={e.id} className="flex gap-3 text-sm">
                <Icon className={`mt-0.5 size-4 shrink-0 ${cfg.className}`} aria-hidden />
                <div className="min-w-0 flex-1 space-y-1">
                  <p>
                    <span className="font-medium">{e.user}</span>{" "}
                    <span className="text-muted-foreground">{verb(e)} · {relativeTime(e.timestamp)}</span>
                  </p>
                  {describe(e)}
                </div>
              </li>
            );
          })}
        </ol>
      )}
    </section>
  );
}
