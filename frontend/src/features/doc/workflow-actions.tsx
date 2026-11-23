import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { ChevronDown, Loader2 } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { api } from "@/lib/api/resource";
import { docKeys } from "@/lib/api/keys";
import { errorMessage } from "@/lib/api/client";
import type { AvailableTransition } from "@/lib/api/generated/AvailableTransition";
import { cn } from "@/lib/utils";

/** The document's workflow state and the actions this user can take now.
 * The server decides (role, condition, self-approval, permissions); the
 * desk only shows what it returns. */
export function useWorkflowStatus(doctype: string, name: string, enabled: boolean) {
  return useQuery({
    queryKey: docKeys.workflow(doctype, name),
    queryFn: () => api.workflowStatus(doctype, name),
    enabled,
  });
}

/** The workflow state as a header badge. */
export function WorkflowStateBadge({ state, docstatus }: { state: string; docstatus: number }) {
  return (
    <Badge
      variant="secondary"
      data-testid="workflow-state"
      className={cn(
        docstatus === 1 && "bg-blue-100 text-blue-800 dark:bg-blue-950 dark:text-blue-200",
        docstatus === 2 && "bg-red-100 text-red-800 dark:bg-red-950 dark:text-red-200",
      )}
    >
      {state}
    </Badge>
  );
}

/** What taking `t` does to a document at `docstatus`, for the dialog. */
function consequence(t: AvailableTransition, docstatus: number, name: string): string {
  if (docstatus === 0 && t.next_doc_status === 1) {
    return `This submits ${name}. A submitted document can no longer be edited, only cancelled and amended.`;
  }
  if (docstatus === 1 && t.next_doc_status === 2) {
    return `This cancels ${name}. It stays on record as cancelled, and can be amended into a new draft.`;
  }
  return `${name} moves to ${t.next_state}.`;
}

/** The form's Actions menu, for DocTypes with an active workflow. It takes
 * the place of Submit and Cancel. */
export function WorkflowActions({
  doctype,
  name,
  docstatus,
  transitions,
  disabledReason,
}: {
  doctype: string;
  name: string;
  docstatus: number;
  transitions: AvailableTransition[];
  /** Why actions can't be taken right now (unsaved changes, say). */
  disabledReason?: string;
}) {
  const qc = useQueryClient();
  const [picked, setPicked] = useState<AvailableTransition | null>(null);
  const [comment, setComment] = useState("");
  const apply = useMutation({
    mutationFn: (t: AvailableTransition) => api.workflowAction(doctype, name, t.action, comment.trim() || undefined),
    onSuccess: async (doc, t) => {
      qc.setQueryData(docKeys.doc(doctype, name), doc);
      setPicked(null);
      setComment("");
      toast.success(`${t.action}: ${name} is now ${t.next_state}`);
      await Promise.all([
        qc.invalidateQueries({ queryKey: docKeys.workflow(doctype, name) }),
        qc.invalidateQueries({ queryKey: docKeys.activity(doctype, name) }),
        qc.invalidateQueries({ queryKey: docKeys.lists(doctype) }),
      ]);
    },
    onError: (e) => toast.error(errorMessage(e)),
  });

  if (transitions.length === 0) return null;
  const cancels = picked !== null && docstatus === 1 && picked.next_doc_status === 2;

  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button type="button" size="sm" disabled={Boolean(disabledReason) || apply.isPending} title={disabledReason}>
            {apply.isPending ? <Loader2 className="size-4 animate-spin" /> : null}
            Actions <ChevronDown className="size-4" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {transitions.map((t) => (
            <DropdownMenuItem key={t.action} onSelect={() => setPicked(t)}>
              {t.action}
            </DropdownMenuItem>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>

      <Dialog
        open={picked !== null}
        onOpenChange={(o) => {
          if (!o && !apply.isPending) setPicked(null);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              {picked?.action} {name}?
            </DialogTitle>
            <DialogDescription>{picked ? consequence(picked, docstatus, name) : null}</DialogDescription>
          </DialogHeader>
          <div className="space-y-2">
            <Label htmlFor="workflow-comment">Comment (optional)</Label>
            <Textarea
              id="workflow-comment"
              rows={3}
              value={comment}
              onChange={(e) => setComment(e.target.value)}
              placeholder="Shown in the document's timeline"
            />
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setPicked(null)} disabled={apply.isPending}>
              Back
            </Button>
            <Button
              type="button"
              variant={cancels ? "destructive" : "default"}
              onClick={() => picked && apply.mutate(picked)}
              disabled={apply.isPending}
            >
              {apply.isPending && <Loader2 className="size-4 animate-spin" />}
              {picked?.action}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
