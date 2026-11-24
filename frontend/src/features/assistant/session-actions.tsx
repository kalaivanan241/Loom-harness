import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Archive, ArchiveRestore, MoreHorizontal, Pencil } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { assistantApi, assistantKeys, type SessionRow } from "@/lib/api/assistant";
import { errorMessage } from "@/lib/api/client";

/** Rename or (un)archive a conversation. Conversations are kept for the
 * record, so archiving is how one leaves the list. */
export function SessionActions({ session, onArchived }: { session: SessionRow; onArchived?: () => void }) {
  const qc = useQueryClient();
  const [renaming, setRenaming] = useState(false);
  const update = useMutation({
    mutationFn: (patch: { title?: string; archived?: boolean }) => assistantApi.updateSession(session.id, patch),
    onSuccess: (row, patch) => {
      void qc.invalidateQueries({ queryKey: assistantKeys.sessions });
      void qc.invalidateQueries({ queryKey: assistantKeys.session(session.id) });
      if (patch.archived !== undefined) {
        toast.success(patch.archived ? `Archived “${row.title}”` : `“${row.title}” is back in your conversations`, {
          action: patch.archived ? { label: "Undo", onClick: () => update.mutate({ archived: false }) } : undefined,
        });
        if (patch.archived) onArchived?.();
      }
    },
    onError: (e) => toast.error(errorMessage(e)),
  });
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon" className="size-7 shrink-0" aria-label={`Actions for ${session.title}`} onClick={(e) => e.stopPropagation()}>
            <MoreHorizontal className="size-4" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" onClick={(e) => e.stopPropagation()}>
          <DropdownMenuItem onSelect={() => setRenaming(true)}>
            <Pencil /> Rename
          </DropdownMenuItem>
          {session.archived ? (
            <DropdownMenuItem onSelect={() => update.mutate({ archived: false })}>
              <ArchiveRestore /> Restore
            </DropdownMenuItem>
          ) : (
            <DropdownMenuItem onSelect={() => update.mutate({ archived: true })}>
              <Archive /> Archive
            </DropdownMenuItem>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
      {renaming && (
        <RenameDialog
          title={session.title}
          busy={update.isPending}
          onClose={() => setRenaming(false)}
          onSave={(title) => update.mutate({ title }, { onSuccess: () => setRenaming(false) })}
        />
      )}
    </>
  );
}

function RenameDialog({ title, busy, onClose, onSave }: { title: string; busy: boolean; onClose: () => void; onSave: (title: string) => void }) {
  const [value, setValue] = useState(title);
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent onClick={(e) => e.stopPropagation()}>
        <DialogHeader>
          <DialogTitle>Rename conversation</DialogTitle>
        </DialogHeader>
        <form
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (value.trim()) onSave(value.trim());
          }}
        >
          <Label htmlFor="conversation-title">Title</Label>
          <Input id="conversation-title" autoFocus maxLength={280} value={value} onChange={(e) => setValue(e.target.value)} />
          <DialogFooter className="mt-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={busy || !value.trim()}>
              Save
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
