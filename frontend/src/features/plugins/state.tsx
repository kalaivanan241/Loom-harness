import { AlertTriangle, CircleCheck, CirclePause, Hourglass } from "lucide-react";
import { cn } from "@/lib/utils";

export interface StateInput {
  state: "enabled" | "disabled";
  active: boolean;
  waiting_for: string[];
  error: string | null;
}

/** What the plugin is doing, as a pill: icon and words, never color alone. */
export function StatePill({ plugin, className }: { plugin: StateInput; className?: string }) {
  const { label, Icon, tone } =
    plugin.state === "disabled"
      ? { label: "Disabled", Icon: CirclePause, tone: "bg-muted text-muted-foreground" }
      : plugin.error
        ? { label: "Failed to start", Icon: AlertTriangle, tone: "bg-destructive/10 text-destructive" }
        : plugin.waiting_for.length > 0
          ? { label: "Waiting", Icon: Hourglass, tone: "bg-chart-warning/15 text-foreground" }
          : plugin.active
            ? { label: "Running", Icon: CircleCheck, tone: "bg-primary/10 text-primary" }
            : { label: "Enabled", Icon: CircleCheck, tone: "bg-muted text-foreground" };
  return (
    <span className={cn("inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs font-medium", tone, className)}>
      <Icon className="size-3.5" aria-hidden />
      {label}
    </span>
  );
}
