import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { Bell } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { ScrollArea } from "@/components/ui/scroll-area";
import { request } from "@/lib/api/client";
import { relativeTime } from "@/lib/meta/format";
import { cn } from "@/lib/utils";

export interface Notice {
  id: number;
  subject: string;
  message: string;
  link: string | null;
  seen: boolean;
  created: string;
}

export const notificationsKey = ["notifications"] as const;

export function NotificationBell() {
  const qc = useQueryClient();
  const router = useRouter();
  const [open, setOpen] = useState(false);
  const { data } = useQuery({
    queryKey: notificationsKey,
    queryFn: () => request<{ data: Notice[]; unseen: number }>("/api/notifications"),
    staleTime: 60_000,
  });
  const markSeen = useMutation({
    mutationFn: () => request("/api/notifications/seen", { method: "POST", body: {} }),
    onSuccess: () => qc.invalidateQueries({ queryKey: notificationsKey }),
  });
  const unseen = data?.unseen ?? 0;
  const notices = data?.data ?? [];

  function openChange(next: boolean) {
    setOpen(next);
    // What was unseen stays highlighted while the list is open.
    if (!next && unseen > 0) markSeen.mutate();
  }

  function follow(link: string) {
    setOpen(false);
    if (unseen > 0) markSeen.mutate();
    if (link.startsWith("/")) void router.navigate({ href: link });
    else window.open(link, "_blank", "noopener,noreferrer");
  }

  return (
    <Popover open={open} onOpenChange={openChange}>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="icon" className="relative" aria-label={unseen ? `Notifications, ${unseen} new` : "Notifications"}>
          <Bell className="size-4" />
          {unseen > 0 && (
            <span className="absolute right-1 top-1 flex min-w-4 items-center justify-center rounded-full bg-primary px-1 text-[10px] font-semibold leading-4 text-primary-foreground tabular-nums">
              {unseen > 99 ? "99+" : unseen}
            </span>
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80 p-0">
        <div className="border-b px-3 py-2 text-sm font-medium">Notifications</div>
        {notices.length === 0 ? (
          <p className="px-3 py-6 text-center text-sm text-muted-foreground">Nothing yet.</p>
        ) : (
          <ScrollArea className="max-h-96">
            <ul className="divide-y">
              {notices.map((n) => (
                <li key={n.id}>
                  <button
                    type="button"
                    disabled={!n.link}
                    onClick={() => n.link && follow(n.link)}
                    className={cn(
                      "flex w-full flex-col gap-0.5 px-3 py-2 text-left text-sm enabled:hover:bg-muted focus-visible:bg-muted focus-visible:outline-none",
                      !n.seen && "bg-primary/5",
                    )}
                  >
                    <span className="flex items-center gap-2 font-medium">
                      {!n.seen && <span className="size-1.5 shrink-0 rounded-full bg-primary" aria-label="New" />}
                      {n.subject}
                    </span>
                    {n.message && <span className="line-clamp-3 text-muted-foreground">{n.message}</span>}
                    <span className="text-xs text-muted-foreground">{relativeTime(n.created)}</span>
                  </button>
                </li>
              ))}
            </ul>
          </ScrollArea>
        )}
      </PopoverContent>
    </Popover>
  );
}
